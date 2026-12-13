use anyhow::{Context, Result};
use clap::Parser;
use skillvolution::{setup, system1};
use std::path::PathBuf;

use cli::{
    agents::run_agents,
    args::{Command, ListKind, System1Command, TelemetryCommand},
    common::{db_path, open, print_json, resolve_project, resolve_project_dir, validate_project},
    hook::{log_hook_error, run_hook},
    publish::{print_agent_file, print_skills, publish},
};

mod cli;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    /// Vault database path; defaults to SKILLVOLUTION_DB, else `vault` in ~/.skillvolution/config.toml, else ~/.skillvolution/skills.db.
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

/// Rust ignores SIGPIPE, so printing into a closed pipe (`skillvolution list | head -1`)
/// panics. Restoring the default makes the process end quietly instead, as unix tools do.
/// Only for the commands that print and end: `serve`, hooks and the commands that talk to
/// the System 1 daemon must keep getting an error from a write to a dead socket (on macOS
/// the socket has no SO_NOSIGPIPE, so the default would kill them). Windows has no SIGPIPE.
#[cfg(unix)]
fn restore_default_sigpipe() {
    // SAFETY: called before any thread exists; `signal` only swaps a handler.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Whether `command` prints to a pipe and never writes to a socket.
#[cfg_attr(not(unix), allow(dead_code))]
fn restores_sigpipe(command: &Command) -> bool {
    matches!(
        command,
        Command::Show { .. }
            | Command::Outcomes { .. }
            | Command::Telemetry(_)
            | Command::Export { .. }
            | Command::Doctor { .. }
            | Command::Search { .. }
            | Command::List { .. }
            | Command::Get { .. }
    )
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    #[cfg(unix)]
    if restores_sigpipe(&cli.command) {
        restore_default_sigpipe();
    }
    match cli.command {
        Command::Purge { id, version, force } => {
            let mut vault = open(&cli.db)?;
            let report = if force {
                vault.purge_forced(&id, version)?
            } else {
                vault.purge(&id, version)?
            };
            println!(
                "Purged {id}: {} revision(s), {} outcome(s){}.",
                report.revisions,
                report.outcomes,
                if report.skill_removed {
                    ", skill removed"
                } else {
                    ""
                }
            );
            if !report.agents_listing.is_empty() {
                if !report.still_published {
                    println!(
                        "warning: agent(s) {} still list {id} in `skills`; their generated files will fail to load it. Republish them without it (`skillvolution agents sync --apply` then updates the files).",
                        report.agents_listing.join(", ")
                    );
                } else {
                    println!(
                        "warning: agent(s) {} list {id} in `skills`; `skillvolution agents sync --apply` repins them to the remaining version.",
                        report.agents_listing.join(", ")
                    );
                }
            }
            for line in &report.agent_warnings {
                println!("{line}");
            }
            if !report.compacted {
                eprintln!(
                    "warning: the data was deleted, but the vault file could not be compacted \
                     while other connections are open, so purged content may linger on disk; \
                     close running AI client sessions and run another purge later to compact it."
                );
            }
        }
        Command::Export { output } => {
            let json = open(&cli.db)?.export_json()?;
            match output {
                Some(path) => std::fs::write(&path, json)
                    .with_context(|| format!("write {}", path.display()))?,
                None => println!("{json}"),
            }
        }
        Command::Import { path } => {
            let json = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))?;
            let report = open(&cli.db)?.import_json(&json)?;
            print_json(&report)?;
            if !report.agents_imported.is_empty() {
                eprintln!(
                    "note: agent(s) {} were imported or updated; review them, then run \
                     `skillvolution agents sync` (a dry run) before `--apply`, since the \
                     generated files can now change.",
                    report.agents_imported.join(", ")
                );
            }
        }
        Command::Backup { path } => {
            open(&cli.db)?.backup(&path)?;
            println!("Backed up to {}.", path.display());
        }
        Command::Doctor { json, fix } => {
            if !skillvolution::doctor::run(&db_path(&cli.db)?, json, fix)? {
                std::process::exit(1);
            }
        }
        Command::Agents(command) => run_agents(&cli.db, command)?,
        Command::Relocate { path } => skillvolution::relocate::run(&db_path(&cli.db)?, &path)?,
        Command::Update {
            version,
            check,
            no_setup,
        } => {
            let args = skillvolution::update::UpdateArgs {
                version,
                check,
                no_setup,
            };
            if !skillvolution::update::run(&db_path(&cli.db)?, cli.db.as_deref(), args)? {
                std::process::exit(1);
            }
        }
        Command::System1(command) => match command {
            System1Command::Install {
                from,
                keep_enabled_state,
            } => {
                system1::install::install(from.as_deref(), !keep_enabled_state, &db_path(&cli.db)?)?
            }
            System1Command::Remove => system1::install::remove()?,
            System1Command::Enable => system1::enable()?,
            System1Command::Disable => system1::disable()?,
            System1Command::Status => system1::status(&db_path(&cli.db)?)?,
        },
        Command::Setup(args) => setup::run(args.with_default_db(cli.db))?,
        Command::Serve { project, client } => {
            validate_project(&project)?;
            let project = resolve_project(project)?;
            eprintln!(
                "skillvolution: project = {}",
                project.as_deref().unwrap_or("none")
            );
            skillvolution::mcp::serve(
                open(&cli.db)?,
                skillvolution::mcp::ServerContext {
                    project,
                    project_dir: resolve_project_dir()?,
                    client: client.map(|c| c.0),
                },
            )?;
        }
        Command::Show { id, version, json } => {
            let vault = open(&cli.db)?;
            let version = match version {
                Some(version) => version,
                None => vault.latest_version(&id)?,
            };
            let revision = vault.inspect(&id, version)?;
            if json {
                print_json(&revision)?;
            } else {
                println!(
                    "{} v{} ({}{}, base v{}, {})",
                    revision.id,
                    revision.version,
                    if revision.kind == "agent" {
                        "agent, "
                    } else {
                        ""
                    },
                    revision.status,
                    revision.expected_version,
                    revision.scope.as_deref().unwrap_or("global")
                );
                if let Some(meta) = &revision.meta {
                    println!("tier: {}", meta.tier);
                    println!("role: {}", meta.role);
                    if let Some(effort) = &meta.effort {
                        println!("effort: {effort}");
                    }
                    println!(
                        "tools: {}",
                        meta.tools
                            .as_ref()
                            .map_or("all".to_owned(), |tools| tools.join(", "))
                    );
                    if !meta.skills.is_empty() {
                        println!("skills: {}", meta.skills.join(", "));
                    }
                }
                if let Some(reviewed_at) = &revision.reviewed_at {
                    println!("reviewed: {reviewed_at}");
                }
                if let Some(note) = &revision.review_note {
                    println!("note: {note}");
                }
                println!("\nevidence:\n{}", revision.evidence);
                let diff = vault.diff(&id, version)?;
                // The meta JSON line is shown above as readable lines.
                let diff: Vec<&str> = diff
                    .lines()
                    .filter(|line| {
                        revision.meta.is_none()
                            || !line
                                .get(1..)
                                .is_some_and(|rest| rest.starts_with("meta: {"))
                    })
                    .collect();
                println!("\n{}", diff.join("\n"));
            }
        }
        Command::Publish {
            path,
            id,
            scope,
            project,
            evidence,
            replace,
        } => publish(&cli.db, path, id, scope, project, evidence, replace)?,
        Command::Search {
            query,
            limit,
            project,
            json,
        } => {
            validate_project(&project)?;
            let project = resolve_project(project)?;
            let vault = open(&cli.db)?;
            let page = vault.search(&query, project.as_deref(), limit, 0)?;
            vault.log_event(
                skillvolution::vault::Event::new("search")
                    .project(project.as_deref())
                    .data(serde_json::json!({
                        "total": page.total,
                        "ids": page.skills.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                    })),
            );
            print_skills(&page, json)?;
        }
        Command::List {
            kind,
            project,
            json,
        } => {
            validate_project(&project)?;
            let project = resolve_project(project)?;
            let vault = open(&cli.db)?;
            let page = vault.search_kind("", project.as_deref(), kind.as_str(), 100, 0)?;
            if json {
                print_skills(&page, json)?;
            } else if kind == ListKind::Agent && page.skills.is_empty() {
                println!("no agents");
            } else if kind == ListKind::Agent {
                for s in &page.skills {
                    let tier = vault
                        .get(&s.id, None, project.as_deref())
                        .ok()
                        .and_then(|v| v.meta)
                        .map_or("?".to_owned(), |m| m.tier);
                    println!(
                        "{} v{} [{}] (tier {tier}, helped {}, failed {}): {}",
                        s.id,
                        s.version,
                        s.scope.as_deref().unwrap_or("global"),
                        s.helped,
                        s.failed,
                        s.description
                    );
                }
                if page.has_more {
                    println!("{} of {}", page.skills.len(), page.total);
                }
            } else {
                print_skills(&page, json)?;
            }
        }
        Command::Get {
            id,
            version,
            project,
        } => {
            validate_project(&project)?;
            let project = resolve_project(project)?;
            let skill = open(&cli.db)?.get(&id, version, project.as_deref())?;
            if skill.kind == "agent" {
                print_agent_file(&skill);
                return Ok(());
            }
            println!(
                "---\nname: {}\ndescription: {}\ntags: [{}]\n{}---\n{}",
                skill.id,
                skillvolution::skill_file::yaml_scalar(&skill.description),
                skill.tags.join(", "),
                if skill.scope.is_some() {
                    "scope: project\n"
                } else {
                    ""
                },
                skill.content.trim_end()
            );
        }
        Command::Deprecate { id } => open(&cli.db)?.set_deprecated(&id, true)?,
        Command::Undeprecate { id } => open(&cli.db)?.set_deprecated(&id, false)?,
        Command::Outcomes {
            id: Some(id), json, ..
        } => {
            let records = open(&cli.db)?.outcomes(&id)?;
            if json {
                print_json(&records)?;
            } else {
                for r in records {
                    println!(
                        "{} {} v{} {}: {}",
                        r.created_at, r.id, r.version, r.result, r.note
                    );
                }
            }
        }
        Command::Outcomes {
            id: None,
            failing,
            unreported,
            json,
        } => {
            let summaries = open(&cli.db)?.outcome_summaries(failing, unreported)?;
            if json {
                print_json(&summaries)?;
            } else {
                for s in summaries {
                    println!(
                        "{} v{}: helped {}, failed {}, not applicable {}, loaded {}, unreported {}",
                        s.id,
                        s.version,
                        s.helped,
                        s.failed,
                        s.not_applicable,
                        s.loaded,
                        s.unreported
                    );
                }
            }
        }
        Command::Telemetry(TelemetryCommand::Summary { since, json }) => {
            let report = open(&cli.db)?.usage_report(&since)?;
            if json {
                print_json(&report)?;
            } else {
                print!("{}", report.render());
            }
        }
        Command::Telemetry(TelemetryCommand::History { id, json }) => {
            let vault = open(&cli.db)?;
            match id {
                Some(id) => {
                    let history = vault.subject_history(&id)?;
                    if json {
                        print_json(&history)?;
                    } else {
                        print!("{}", history.render());
                    }
                }
                None => {
                    let history = vault.usage_history()?;
                    if json {
                        print_json(&history)?;
                    } else {
                        print!("{}", history.render());
                    }
                }
            }
        }
        Command::Telemetry(TelemetryCommand::Events {
            kind,
            since,
            limit,
            json,
        }) => {
            let events = open(&cli.db)?.list_events(kind.as_deref(), since.as_deref(), limit)?;
            if json {
                print_json(&events)?;
            } else {
                for event in events {
                    println!("{}", event.render());
                }
            }
        }
        // Hooks fail open: a hook error must never block or break the client's
        // session, so it is reported on stderr and the process still exits 0.
        Command::Hook(event) => {
            let (hook, client) = event.origin();
            if let Err(error) = run_hook(event, &cli.db) {
                eprintln!("skillvolution hook: {error:#}");
                log_hook_error(&cli.db, hook, client, &error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Cli, restores_sigpipe};
    use clap::Parser;

    fn restores(args: &[&str]) -> bool {
        let cli = Cli::try_parse_from(std::iter::once("skillvolution").chain(args.iter().copied()))
            .unwrap();
        restores_sigpipe(&cli.command)
    }

    #[test]
    fn only_commands_that_print_and_end_restore_sigpipe() {
        for args in [
            &["list"][..],
            &["search", "x"],
            &["get", "a"],
            &["telemetry", "summary"],
        ] {
            assert!(restores(args), "{args:?}");
        }
        for args in [
            &["serve"][..],
            &["hook", "prompt"],
            &["system1", "status"],
            &["publish", "f.md"],
        ] {
            assert!(!restores(args), "{args:?}");
        }
    }
}
