use super::args::PublishScope;
use super::common::{open, print_json, resolve_project, validate_project};
use anyhow::{Context, Result};
use skillvolution::vault::Vault;
use std::path::PathBuf;

const AGENT_TEMPLATE: &str = "---
name: my-agent-id
description: Use when <task the orchestrator should delegate>
tier: mid              # high | mid | low
tools: [read, edit, shell, mcp]   # optional; omit it to allow all (read, edit, shell, web, mcp)
skills: [some-skill]   # optional vault skills to load; needs mcp in tools
---
## Role
...
## Procedure
...
## Output contract
...
## Limits
...";

const SKILL_TEMPLATE: &str = "---
name: my-skill-id
description: Use when <situation or symptom an agent would search for>
tags: [tool, topic]
---
## When to use
...
## Procedure
1. ...
## Pitfalls
- ...
## Verification
...";

/// The outcome of publishing one skill file.
pub(crate) enum Published {
    Done {
        id: String,
        version: i64,
        scope: &'static str,
        agent: bool,
    },
    Skipped {
        id: String,
        version: i64,
    },
}

/// How a skill file is published: the CLI flags shared by every file.
struct PublishOptions<'a> {
    scope: Option<PublishScope>,
    project: &'a Option<String>,
    evidence: &'a str,
    replace: bool,
    /// An existing id without `replace` is `Skipped` rather than an error.
    skip_existing: bool,
}

/// Publishes the SKILL.md at `path`. `Err(problems)` lists everything wrong with the file.
fn publish_file(
    vault: &mut Vault,
    path: &std::path::Path,
    id: Option<String>,
    opts: &PublishOptions,
) -> Result<std::result::Result<Published, Vec<String>>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let file = skillvolution::skill_file::parse(&text);
    let named_agent = path.file_name().is_some_and(|n| n == "AGENT.md");
    let is_agent = file.is_agent() || named_agent;
    // A file named SKILL.md or AGENT.md without a `name` takes its directory's name.
    let fallback = path
        .file_name()
        .is_some_and(|n| n == "SKILL.md" || n == "AGENT.md")
        .then(|| std::path::absolute(path).ok())
        .flatten()
        .and_then(|p| {
            p.parent()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        });
    let id = id.or(file.name.clone()).or(fallback);
    let meta = file.agent_meta();
    let mut problems = if is_agent {
        skillvolution::vault::agent_problems(
            id.as_deref(),
            file.description.as_deref(),
            &file.tags,
            &file.content,
            &meta,
        )
    } else {
        skillvolution::vault::skill_problems(
            id.as_deref(),
            file.description.as_deref(),
            &file.tags,
            &file.content,
        )
    };
    problems.extend(file.problems.iter().cloned());
    let file_scope = match file.scope.as_deref() {
        Some("project") => Some(PublishScope::Project),
        Some(_) => Some(PublishScope::Global),
        None => None,
    };
    let scope = opts.scope.or(file_scope).unwrap_or(PublishScope::Global);
    let project = if scope == PublishScope::Project {
        let project = resolve_project(opts.project.clone())?;
        if project.is_none() {
            problems.push(
                "scope project needs a project key: run inside a git repository or pass --project KEY"
                    .into(),
            );
        }
        project
    } else {
        None
    };
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    let (id, description) = (id.unwrap(), file.description.unwrap());
    let current = vault.published_version(&id)?;
    if current > 0 && !opts.replace {
        if let Some(stored) = vault.kind(&id)? {
            let want = if is_agent { "agent" } else { "skill" };
            if stored != want {
                return Ok(Err(vec![skillvolution::vault::kind_conflict(&id, &stored)]));
            }
        }
        if opts.skip_existing {
            return Ok(Ok(Published::Skipped {
                id,
                version: current,
            }));
        }
        anyhow::bail!(
            "{} {id} already exists at v{current}; pass --replace to publish v{}",
            if is_agent { "agent" } else { "skill" },
            current + 1
        );
    }
    let project_scope = project.as_deref();
    if current == 0 {
        print_resemblance(
            vault,
            project_scope,
            &id,
            &description,
            &file.tags,
            &file.content,
            is_agent,
        );
    }
    let proposal = skillvolution::vault::Proposal {
        id: &id,
        description: &description,
        tags: &file.tags,
        content: &file.content,
        evidence: opts.evidence,
        expected_version: current,
        scope: project_scope,
        verdict: if project_scope.is_some() {
            "keep project"
        } else {
            "keep global"
        },
        verdict_reason: "published manually from the CLI by the user",
        replaces_proven: opts.replace,
    };
    let revision = if is_agent {
        vault.propose_agent(&proposal, &meta)?
    } else {
        vault.propose(&proposal)?
    };
    Ok(Ok(Published::Done {
        id: revision.id,
        version: revision.version,
        scope: project_scope.map_or("global", |_| "project"),
        agent: is_agent,
    }))
}

/// Prints to stderr the vault entries that resemble the file about to be published as a new
/// id, so the person can judge; the publish is never refused for it. System 1 answers only when
/// its daemon already runs (it is never started here); otherwise, or when anything fails, the
/// lexical comparison does, or nothing is printed.
fn print_resemblance(
    vault: &Vault,
    project: Option<&str>,
    id: &str,
    description: &str,
    tags: &[String],
    content: &str,
    is_agent: bool,
) {
    use skillvolution::{mcp, system1};
    let waits = system1::enabled_waits();
    let mut client = waits.as_ref().and_then(|waits| {
        let client = system1::Client::connect(vault.path()?, waits.hello).ok()?;
        client.ready().then_some(client)
    });
    let deadline = waits.map(|waits| std::time::Instant::now() + waits.hook_score);
    let candidate = mcp::Candidate {
        kind: if is_agent {
            skillvolution_system1::protocol::Kind::Agent
        } else {
            skillvolution_system1::protocol::Kind::Skill
        },
        id,
        description,
        tags,
        content,
    };
    let system1 = deadline
        .filter(|_| client.is_some())
        .map(|at| (&mut client, at));
    let Ok(found) = mcp::resembling(vault, project, &candidate, system1) else {
        return;
    };
    if found.matches.is_empty() {
        return;
    }
    eprintln!("{id} resembles existing vault entries:");
    for entry in found.matches {
        match entry.similarity {
            Some(similarity) => eprintln!(
                "  {} v{} (similarity {similarity:.3})",
                entry.id, entry.version
            ),
            None => eprintln!("  {} v{}", entry.id, entry.version),
        }
    }
}

/// Records a `publish` event for a published file, or a `publish_rejected` one with
/// the (scrubbed) problems for a rejected one. A skipped file is neither.
fn log_publish(vault: &Vault, result: &std::result::Result<Published, Vec<String>>) {
    use skillvolution::vault::{Event, MAX_REASON_CHARS, scrub_text};
    match result {
        Ok(Published::Done {
            id,
            version,
            scope,
            agent,
        }) => vault.log_event(Event::new("publish").subject(id, Some(*version)).data(
            serde_json::json!({
                "scope": scope,
                "agent": agent,
            }),
        )),
        Ok(Published::Skipped { .. }) => {}
        Err(problems) => vault.log_event(Event::new("publish_rejected").data(serde_json::json!({
            "reasons": problems
                .iter()
                .take(5)
                .map(|problem| scrub_text(problem, MAX_REASON_CHARS))
                .collect::<Vec<_>>(),
        }))),
    }
}

pub(crate) fn publish(
    db: &Option<PathBuf>,
    path: PathBuf,
    id: Option<String>,
    scope: Option<PublishScope>,
    project: Option<String>,
    evidence: String,
    replace: bool,
) -> Result<()> {
    validate_project(&project)?;
    let skill_template = format!(
        "A SKILL.md looks like this:\n\n{SKILL_TEMPLATE}\n\nSee 'Publishing a skill manually' in docs/guide.md."
    );
    let agent_template = format!("An AGENT.md looks like this:\n\n{AGENT_TEMPLATE}");
    let template_for = |file: &std::path::Path| {
        if file.file_name().is_some_and(|n| n == "AGENT.md") {
            agent_template.clone()
        } else {
            skill_template.clone()
        }
    };
    let mut opts = PublishOptions {
        scope,
        project: &project,
        evidence: &evidence,
        replace,
        skip_existing: false,
    };
    if path.is_dir() && !path.join("SKILL.md").is_file() && !path.join("AGENT.md").is_file() {
        anyhow::ensure!(
            id.is_none(),
            "--id cannot be used when publishing a directory of skills"
        );
        let mut files: Vec<PathBuf> = std::fs::read_dir(&path)
            .with_context(|| format!("read {}", path.display()))?
            .filter_map(|e| e.ok())
            .flat_map(|e| [e.path().join("SKILL.md"), e.path().join("AGENT.md")])
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        anyhow::ensure!(
            !files.is_empty(),
            "no SKILL.md or AGENT.md in {} or in its subdirectories",
            path.display()
        );
        opts.skip_existing = true;
        let mut vault = open(db)?;
        let (mut done, mut skipped, mut rejected) = (0, 0, 0);
        let mut templates = Vec::new();
        for file in &files {
            let result = publish_file(&mut vault, file, None, &opts)
                .unwrap_or_else(|e| Err(vec![format!("{e:#}")]));
            log_publish(&vault, &result);
            match result {
                Ok(Published::Done {
                    id,
                    version,
                    scope,
                    agent,
                }) => {
                    done += 1;
                    let kind = if agent { ", agent" } else { "" };
                    println!("[published] {id} v{version} ({scope}{kind})");
                }
                Ok(Published::Skipped { id, version }) => {
                    skipped += 1;
                    println!("[skipped] {id}: already at v{version}; pass --replace");
                }
                Err(problems) => {
                    rejected += 1;
                    let template = template_for(file);
                    if !templates.contains(&template) {
                        templates.push(template);
                    }
                    println!("[rejected] {}:", file.display());
                    for problem in problems {
                        println!("  - {problem}");
                    }
                }
            }
        }
        for template in &templates {
            println!("\n{template}");
        }
        println!("\n{done} published, {skipped} skipped, {rejected} rejected");
        if rejected > 0 {
            std::process::exit(1);
        }
        return Ok(());
    }
    let path = if path.is_dir() {
        let skill = path.join("SKILL.md");
        if skill.is_file() {
            skill
        } else {
            path.join("AGENT.md")
        }
    } else {
        path
    };
    let mut vault = open(db)?;
    let result = publish_file(&mut vault, &path, id, &opts)?;
    log_publish(&vault, &result);
    match result {
        Ok(Published::Done {
            id,
            version,
            scope,
            agent,
        }) => {
            let kind = if agent { ", agent" } else { "" };
            println!("Published {id} v{version} ({scope}{kind}).")
        }
        Ok(Published::Skipped { .. }) => unreachable!("single-file publish never skips"),
        Err(problems) => {
            let list: String = problems.iter().map(|p| format!("- {p}\n")).collect();
            anyhow::bail!(
                "{} cannot be published:\n{list}\n{}",
                path.display(),
                template_for(&path)
            );
        }
    }
    Ok(())
}

/// Prints an agent as an AGENT.md that `publish --replace` accepts.
pub(crate) fn print_agent_file(agent: &skillvolution::vault::SkillView) {
    let meta = agent
        .meta
        .clone()
        .unwrap_or_else(|| skillvolution::skill_file::parse("").agent_meta());
    let scope = agent.scope.is_some().then_some("project");
    println!(
        "{}",
        skillvolution::skill_file::agent_md(
            &agent.id,
            &agent.description,
            &agent.tags,
            scope,
            &meta,
            &agent.content
        )
    );
}

pub(crate) fn print_skills(page: &skillvolution::vault::SearchPage, json: bool) -> Result<()> {
    if json {
        return print_json(page);
    }
    for s in &page.skills {
        println!(
            "{} v{} [{}] (helped {}, failed {}): {}",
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
    Ok(())
}
