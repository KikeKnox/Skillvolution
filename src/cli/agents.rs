use super::args::{AgentsCommand, ModelRef, ModelsAction};
use super::common::{open, parse_days, resolve_project, validate_project};
use anyhow::{Context, Result};
use std::path::PathBuf;

/// The vault project key and the directory agent files go in: `--global` is the per-user
/// directories (no project at all), otherwise the enclosing git repo (or the working
/// directory) of the current directory.
fn agent_scope(global: bool, project: Option<String>) -> Result<(Option<String>, Option<PathBuf>)> {
    if global {
        return Ok((None, None));
    }
    validate_project(&project)?;
    let key = resolve_project(project)?;
    let cwd = std::env::current_dir().context("determine current directory")?;
    let dir = skillvolution::project::repo_dir(&cwd).unwrap_or(cwd);
    Ok((key, Some(dir)))
}

fn scope_name(global: bool) -> &'static str {
    if global { "global" } else { "project" }
}

/// The line `models remove/enable/disable` print; no matching row is a failure.
fn model_rows_report(
    reference: &ModelRef,
    verb: &str,
    count: usize,
    failed: &mut bool,
) -> Vec<String> {
    if count == 0 {
        *failed = true;
        return vec![format!(
            "No stored model `{}` for {} {}.",
            reference.model, reference.client, reference.tier
        )];
    }
    vec![format!(
        "{verb} {count} row{} for {} {} `{}`.",
        if count == 1 { "" } else { "s" },
        reference.client,
        reference.tier,
        reference.model
    )]
}

/// What `agents promotion` prints.
fn promotion_report(status: &skillvolution::vault::PromotionStatus, changed: bool) -> Vec<String> {
    let s = &status.settings;
    let mut lines = Vec::new();
    if changed {
        lines.push("Saved the promotion thresholds.".to_owned());
    }
    lines.push(format!(
        "Promotion thresholds: window {}d, min share {}%, min projects {}, min delegations {} (mean per using project).",
        s.window_days, s.min_share, s.min_projects, s.min_delegations
    ));
    lines.push(format!("Active projects in the window: {}.", status.active));
    let list = |items: Vec<String>| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    };
    lines.push(format!(
        "Candidates: {}.",
        list(status.candidates.iter().map(|c| c.render()).collect())
    ));
    lines.push(format!("Promoted: {}.", list(status.promoted.clone())));
    lines
}

pub(crate) fn run_agents(db: &Option<PathBuf>, command: AgentsCommand) -> Result<()> {
    use skillvolution::agents;
    let mut failed = false;
    let lines = match command {
        AgentsCommand::Models { action: None } => agents::models_table(&open(db)?.client_models()?),
        AgentsCommand::Models {
            action:
                Some(ModelsAction::Set {
                    client,
                    tier,
                    model,
                    effort,
                }),
        } => {
            let vault = open(db)?;
            let stored = vault.client_models()?;
            let kept = effort.is_none();
            let effort = effort.or_else(|| agents::current_effort(&stored, &client, &tier));
            vault.set_agent_model(&client, &tier, &model, effort.as_deref())?;
            let mut lines = vec![format!(
                "Mapped {client} {tier} to {model}{}.",
                match (&effort, kept) {
                    (Some(e), true) => format!(" (effort {e} kept)"),
                    (Some(e), false) => format!(" (effort {e})"),
                    (None, _) => String::new(),
                }
            )];
            lines.extend(agents::model_warning(&client, &model).map(|w| format!("warning: {w}")));
            if client == "opencode" && effort.is_some() {
                lines.push(
                    "warning: effort is stored, but OpenCode files do not carry effort".into(),
                );
            }
            lines
        }
        AgentsCommand::Models {
            action: Some(ModelsAction::Unset { client, tier }),
        } => {
            let removed = open(db)?.unset_agent_model(&client, &tier)?;
            vec![if removed {
                format!(
                    "Removed the stored mapping for {client} {tier}; it reverts to the default."
                )
            } else {
                format!("No stored mapping for {client} {tier}; nothing to remove.")
            }]
        }
        AgentsCommand::Models {
            action:
                Some(ModelsAction::Add {
                    client,
                    tier,
                    model,
                    provider,
                    effort,
                    priority,
                }),
        } => {
            let row = open(db)?.add_client_model(
                &client,
                &tier,
                &model,
                provider.as_deref(),
                effort.as_deref(),
                priority,
            )?;
            let mut lines = vec![format!(
                "Added {client} {tier} {} `{model}` (priority {}).",
                row.provider, row.priority
            )];
            lines.extend(agents::model_warning(&client, &model).map(|w| format!("warning: {w}")));
            lines
        }
        AgentsCommand::Models {
            action: Some(ModelsAction::Remove(r)),
        } => {
            let count = open(db)?.remove_client_model(&r.selector())?;
            model_rows_report(&r, "Removed", count, &mut failed)
        }
        AgentsCommand::Models {
            action: Some(ModelsAction::Enable(r)),
        } => {
            let count = open(db)?.set_client_model_enabled(&r.selector(), true)?;
            model_rows_report(&r, "Enabled", count, &mut failed)
        }
        AgentsCommand::Models {
            action: Some(ModelsAction::Disable(r)),
        } => {
            let count = open(db)?.set_client_model_enabled(&r.selector(), false)?;
            model_rows_report(&r, "Disabled", count, &mut failed)
        }
        AgentsCommand::Add {
            ids,
            global,
            project,
            force,
        } => {
            let (key, dir) = agent_scope(global, project)?;
            let vault = open(db)?;
            let (lines, changes) =
                agents::add_with_changes(&vault, &ids, key.as_deref(), dir.as_deref(), force)?;
            agents::log_agent_events(&vault, &changes, scope_name(global), key.as_deref());
            lines
        }
        AgentsCommand::Remove { ids, global } => {
            let (key, dir) = agent_scope(global, None)?;
            let (lines, missing, changes) = agents::remove_with_changes(&ids, dir.as_deref())?;
            failed = missing > 0;
            // Recording is best effort: removing needs no vault, so a vault that
            // cannot be opened must not fail it.
            if let Ok(vault) = open(db) {
                agents::log_agent_events(&vault, &changes, scope_name(global), key.as_deref());
            }
            lines
        }
        AgentsCommand::Sync {
            apply,
            global,
            project,
            force,
        } => {
            let (key, dir) = agent_scope(global, project)?;
            let vault = open(db)?;
            let (lines, changes) =
                agents::sync_with_changes(&vault, key.as_deref(), dir.as_deref(), apply, force)?;
            agents::log_agent_events(&vault, &changes, scope_name(global), key.as_deref());
            lines
        }
        AgentsCommand::Promotion {
            window,
            min_share,
            min_projects,
            min_delegations,
        } => {
            let vault = open(db)?;
            let mut settings = vault.promotion_settings()?;
            let changed = window.is_some()
                || min_share.is_some()
                || min_projects.is_some()
                || min_delegations.is_some();
            if let Some(window) = window {
                settings.window_days = parse_days(&window)?;
            }
            settings.min_share = min_share.unwrap_or(settings.min_share);
            settings.min_projects = min_projects.unwrap_or(settings.min_projects);
            settings.min_delegations = min_delegations.unwrap_or(settings.min_delegations);
            if changed {
                vault.set_promotion_settings(&settings)?;
            }
            promotion_report(&vault.promotion_status()?, changed)
        }
        AgentsCommand::Import { path, output } => {
            anyhow::ensure!(
                output.is_some() || !path.is_dir(),
                "importing a directory needs -o DIR"
            );
            let mut rejected = false;
            for (file, item) in agents::import(&open(db)?, &path)? {
                let item = match item {
                    Ok(item) => item,
                    Err(e) => {
                        // Without -o the AGENT.md goes to stdout, often redirected.
                        let line = format!("[rejected] {}: {e:#}", file.display());
                        if output.is_some() {
                            println!("{line}");
                        } else {
                            eprintln!("{line}");
                        }
                        rejected = true;
                        continue;
                    }
                };
                for note in &item.notes {
                    eprintln!("note: {}: {note}", item.id);
                }
                match &output {
                    None => print!("{}", item.text),
                    Some(dir) => {
                        use std::io::Write;
                        let target = dir.join(&item.id).join("AGENT.md");
                        if target.symlink_metadata().is_ok() {
                            println!("[skipped] {}: exists", target.display());
                            continue;
                        }
                        std::fs::create_dir_all(target.parent().unwrap())?;
                        let written = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&target)
                            .and_then(|mut f| f.write_all(item.text.as_bytes()));
                        match written {
                            Ok(()) => println!("Wrote {}", target.display()),
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                                println!("[skipped] {}: exists", target.display())
                            }
                            Err(e) => {
                                return Err(e)
                                    .with_context(|| format!("write {}", target.display()));
                            }
                        }
                    }
                }
            }
            failed = rejected;
            Vec::new()
        }
    };
    for line in lines {
        println!("{line}");
    }
    if failed {
        std::process::exit(1);
    }
    Ok(())
}
