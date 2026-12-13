use super::{
    AgentChange, FileState, Target, file_state,
    models::{allowed_models, model_for},
    plan::{
        backup_note, configured_targets, contains_marker, double_install_warning, is_current, plan,
    },
    resolve::{placement_error, resolve, same_dir, skill_warnings},
};
use crate::{
    clients::ModelChoice,
    git_exclude,
    setup::{self, Edit},
    vault::{ClientModel, Vault, validate_id},
};
use anyhow::{Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Writes `ids` for every configured client (project dir when `project_dir` is given,
/// else per-user). Refuses before writing anything if a target file is not ours, unless
/// `force`, which overwrites foreign and hand-edited files after a backup.
pub fn add(
    vault: &Vault,
    ids: &[String],
    project_key: Option<&str>,
    project_dir: Option<&Path>,
    force: bool,
) -> Result<Vec<String>> {
    Ok(add_with_changes(vault, ids, project_key, project_dir, force)?.0)
}

/// `add`, also returning the files it wrote.
pub fn add_with_changes(
    vault: &Vault,
    ids: &[String],
    project_key: Option<&str>,
    project_dir: Option<&Path>,
    force: bool,
) -> Result<(Vec<String>, Vec<AgentChange>)> {
    let options = InstallOptions {
        force,
        ..InstallOptions::default()
    };
    let report = install(vault, ids, project_key, project_dir, &options)?;
    Ok((report.lines, report.changes))
}

/// What `install` does beyond `add`'s defaults.
#[derive(Default)]
pub struct InstallOptions<'a> {
    /// Overwrite foreign and hand-edited files after a backup.
    pub force: bool,
    /// Write only for this client instead of every configured one.
    pub client: Option<Target>,
    /// This model instead of the tier's best one; it must be one of `allowed_models` (the
    /// tier's or a higher tier's) on every client written.
    pub model: Option<&'a str>,
}

/// What `install` did: `add`'s output lines, the files it wrote (for the `agent_*`
/// events), every file it considered, and the notes among its lines (warnings, the
/// shell/edit and Cursor notes, an exclude that could not be written) as plain text.
pub struct InstallReport {
    pub lines: Vec<String>,
    pub changes: Vec<AgentChange>,
    pub files: Vec<InstalledFile>,
    pub notes: Vec<String>,
}

/// One agent file `install` considered.
#[derive(Debug)]
pub struct InstalledFile {
    pub target: Target,
    pub id: String,
    pub version: i64,
    pub path: PathBuf,
    /// `added`, `updated`, `overwritten`, `unchanged`, or `edited` (hand-edited, skipped).
    pub status: &'static str,
    /// The model written in the file, if any.
    pub model: Option<String>,
}

/// The model `target` writes for `tier`: the tier's best, or `requested` when it is an
/// enabled model of the tier or of a higher tier there (the tier is the agent's minimum),
/// with the effort of that model's own tier entry.
fn chosen_model(
    stored: &[ClientModel],
    target: Target,
    tier: &str,
    requested: Option<&str>,
) -> Result<Option<ModelChoice>> {
    let Some(requested) = requested else {
        return Ok(model_for(stored, target, tier));
    };
    let models = allowed_models(stored, target, tier);
    if let Some(found) = models.iter().find(|m| m.model == requested) {
        return Ok(Some((found.model.clone(), found.effort.clone())));
    }
    if models.is_empty() {
        bail!(
            "{} has no {tier} model configured, so `{requested}` cannot be used; add one with \
             `skillvolution agents models add {} {tier} {requested}`",
            target.display_name(),
            target.token()
        );
    }
    bail!(
        "`{requested}` is not an enabled {} model of tier {tier} or higher; use one of: {} (see list_models)",
        target.display_name(),
        models
            .iter()
            .map(|m| m.model.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `add` with options: the code behind `agents add` and the MCP `install_agent`.
pub fn install(
    vault: &Vault,
    ids: &[String],
    project_key: Option<&str>,
    project_dir: Option<&Path>,
    options: &InstallOptions,
) -> Result<InstallReport> {
    let force = options.force;
    let targets = match options.client {
        Some(target) => vec![target],
        None => configured_targets(project_dir),
    };
    ensure!(
        !targets.is_empty(),
        "{}",
        if project_dir.is_some() {
            "no configured client supports agents; run `skillvolution setup` (per user) or \
             `skillvolution setup --project DIR` for Claude Code or OpenCode"
        } else {
            "no client with agent support is set up for the user; run `skillvolution setup` \
             (global is its default) for Claude Code or OpenCode"
        }
    );
    let models = vault.client_models()?;
    let mut agents = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for id in ids {
        validate_id(id)?;
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let agent = match resolve(vault, id, project_key) {
            Ok(agent) => agent,
            Err(e) => {
                if project_key.is_none()
                    && project_dir.is_none()
                    && vault.published_version(id)? > 0
                    && vault.kind(id)?.as_deref() == Some("agent")
                {
                    bail!(
                        "{id} is project-scoped; run `skillvolution agents add {id}` (without --global) inside its project"
                    );
                }
                return Err(e);
            }
        };
        agents.push(agent);
    }
    let mut choices = Vec::new();
    for agent in &agents {
        for &target in &targets {
            let choice = chosen_model(&models, target, &agent.meta.tier, options.model)?;
            choices.push((target, agent.id.clone(), choice));
        }
    }
    let choice = |target: Target, id: &str| {
        choices
            .iter()
            .find(|(t, i, _)| *t == target && i == id)
            .and_then(|(.., choice)| choice.clone())
    };
    let (mut lines, mut edits, mut backups) = (Vec::new(), Vec::new(), Vec::new());
    let (mut changes, mut files, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    // A note goes to the printed lines (indented as given) and, trimmed, to `notes`.
    let mut note = |lines: &mut Vec<String>, line: String| {
        notes.push(line.trim().to_owned());
        lines.push(line);
    };
    for agent in &agents {
        for warning in skill_warnings(vault, agent) {
            note(&mut lines, warning);
        }
        if agent.deprecated {
            note(
                &mut lines,
                format!(
                    "[deprecated] {}: deprecated in the vault; not added",
                    agent.id
                ),
            );
            continue;
        }
        if !agent.meta.skills.is_empty()
            && (agent.meta.allows("shell") || agent.meta.allows("edit"))
        {
            note(
                &mut lines,
                format!(
                    "note: {}: its vault skills run with its shell/edit tools and stay pinned to the versions listed in the file until `skillvolution agents sync --apply`",
                    agent.id
                ),
            );
        }
        for &target in &targets {
            if let Some(problem) = placement_error(target, agent, project_dir) {
                bail!("{problem}");
            }
            let model = choice(target, &agent.id);
            let written_model = model.as_ref().map(|(m, _)| m.clone());
            // An explicit model is pinned in the marker; without one any pin is cleared.
            let pin = options.model.map(str::to_owned);
            let plan = plan(target, agent, project_dir, model, pin)?;
            let mut file = InstalledFile {
                target,
                id: agent.id.clone(),
                version: agent.version,
                path: plan.path.clone(),
                status: "unchanged",
                model: written_model,
            };
            let (tag, kind) = match file_state(&plan.path)? {
                state @ (FileState::Foreign | FileState::Edited(_)) if force => {
                    let kind = if matches!(state, FileState::Foreign) {
                        "agent_install"
                    } else {
                        "agent_update"
                    };
                    // `fs_safe::write` skips its own backup when old and new both carry
                    // the marker (an edited file, or a renamed copy of a generated one).
                    if fs::read(&plan.path).is_ok_and(|old| contains_marker(&old)) {
                        backups.push(plan.path.clone());
                    }
                    note(&mut lines, format!("  {}", backup_note(&plan.path)));
                    ("overwritten", kind)
                }
                FileState::Foreign => bail!(
                    "{} exists and was not generated by skillvolution; move or delete it first, or pass --force to overwrite it (a backup is kept)",
                    plan.path.display()
                ),
                FileState::Edited(_) => {
                    lines.push(format!(
                        "[edited] {} {}: {} was edited by hand; skipped (--force overwrites it after a backup)",
                        target.display_name(),
                        agent.id,
                        plan.path.display()
                    ));
                    file.status = "edited";
                    files.push(file);
                    continue;
                }
                FileState::Managed(m) if is_current(&m, agent.version, &plan) => {
                    lines.push(format!(
                        "[unchanged] {} {} v{}",
                        target.display_name(),
                        agent.id,
                        agent.version
                    ));
                    if let Some(warning) = double_install_warning(target, &agent.id, project_dir) {
                        note(&mut lines, warning);
                    }
                    files.push(file);
                    continue;
                }
                FileState::Managed(_) => ("updated", "agent_update"),
                FileState::Missing => ("added", "agent_install"),
            };
            changes.push(AgentChange {
                kind,
                target,
                id: agent.id.clone(),
                version: Some(agent.version),
            });
            lines.push(format!(
                "[{tag}] {} {} v{} -> {}",
                plan.target.display_name(),
                agent.id,
                agent.version,
                plan.path.display()
            ));
            for warning in &plan.warnings {
                note(&mut lines, format!("  warning: {warning}"));
            }
            if let Some(warning) = double_install_warning(target, &agent.id, project_dir) {
                note(&mut lines, warning);
            }
            edits.push(Edit::Write(plan.path, plan.text));
            file.status = tag;
            files.push(file);
        }
    }
    setup::validate_edits(&edits)?;
    backups
        .iter()
        .try_for_each(|path| setup::backup_file(path))?;
    setup::write_all(edits)?;
    let ours: Vec<PathBuf> = files
        .iter()
        .filter(|f| f.status != "edited")
        .map(|f| f.path.clone())
        .collect();
    if let Some(excluded) = exclude_from_git(project_dir, &ours, true) {
        note(&mut lines, excluded);
    }
    if targets.contains(&Target::ClaudeCode) {
        note(
            &mut lines,
            "note: Cursor also reads .claude/agents/ and may not accept Claude Code model aliases"
                .into(),
        );
    }
    Ok(InstallReport {
        lines,
        changes,
        files,
        notes,
    })
}

/// Adds (or, with `add` false, removes) the `.git/info/exclude` lines of `paths` that lie
/// in a project's own agent directories; per-user files are never excluded. A note when
/// that could not be done.
pub(super) fn exclude_from_git(
    project_dir: Option<&Path>,
    paths: &[PathBuf],
    add: bool,
) -> Option<String> {
    let dir = project_dir?;
    let user_dirs: Vec<PathBuf> = Target::all().filter_map(|t| t.dir(None).ok()).collect();
    let in_project: Vec<PathBuf> = paths
        .iter()
        .filter(|path| {
            path.parent()
                .is_some_and(|parent| !user_dirs.iter().any(|user| same_dir(parent, user)))
        })
        .cloned()
        .collect();
    if add {
        git_exclude::add(dir, &in_project)
    } else {
        git_exclude::remove(dir, &in_project)
    }
}

/// Deletes our unedited generated files for `ids` in every client's directory. The
/// count is how many ids had nothing removed (not installed, or only foreign/edited files).
pub fn remove(ids: &[String], project_dir: Option<&Path>) -> Result<(Vec<String>, usize)> {
    let (lines, missing, _) = remove_with_changes(ids, project_dir)?;
    Ok((lines, missing))
}

/// `remove`, also returning the files it deleted.
pub fn remove_with_changes(
    ids: &[String],
    project_dir: Option<&Path>,
) -> Result<(Vec<String>, usize, Vec<AgentChange>)> {
    let (mut lines, mut edits, mut missing) = (Vec::new(), Vec::new(), 0);
    let mut changes = Vec::new();
    for id in ids {
        validate_id(id)?;
        let (mut found, mut removed) = (false, false);
        for target in Target::all() {
            let path = target.dir(project_dir)?.join(format!("{id}.md"));
            let name = target.display_name();
            match file_state(&path)? {
                FileState::Missing => continue,
                FileState::Managed(_) => {
                    lines.push(format!("[removed] {name} {id} -> {}", path.display()));
                    edits.push(Edit::Delete(path));
                    changes.push(AgentChange {
                        kind: "agent_remove",
                        target,
                        id: id.clone(),
                        version: None,
                    });
                    removed = true;
                }
                FileState::Edited(_) => lines.push(format!(
                    "[edited] {name} {id}: edited by hand; delete it yourself or `skillvolution agents import` it"
                )),
                FileState::Foreign => lines.push(format!(
                    "[foreign] {name} {id}: {} was not generated by skillvolution; left alone",
                    path.display()
                )),
            }
            found = true;
        }
        if !found || !removed {
            missing += 1;
        }
        if !found {
            lines.push(format!(
                "{id}: not installed{}",
                if project_dir.is_some() {
                    " in this project (pass --global for the per-user directories)"
                } else {
                    " in the per-user directories"
                }
            ));
        }
    }
    let deleted: Vec<PathBuf> = edits.iter().map(|e| e.path().to_path_buf()).collect();
    setup::write_all(edits)?;
    lines.extend(exclude_from_git(project_dir, &deleted, false));
    Ok((lines, missing, changes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::ClientModel;

    fn row(tier: &str, model: &str, effort: &str) -> ClientModel {
        ClientModel {
            client: "claude-code".into(),
            provider: String::new(),
            model: model.into(),
            tier: tier.into(),
            effort: Some(effort.into()),
            priority: 0,
            enabled: true,
        }
    }

    #[test]
    fn a_higher_tier_model_is_accepted_with_its_own_effort() {
        let got = chosen_model(&[], Target::ClaudeCode, "mid", Some("opus"))
            .unwrap()
            .unwrap();
        assert_eq!(got, ("opus".to_owned(), Some("high".to_owned())));
        let stored = [row("high", "big", "max"), row("mid", "sonnet", "low")];
        let got = chosen_model(&stored, Target::ClaudeCode, "mid", Some("big"))
            .unwrap()
            .unwrap();
        assert_eq!(got, ("big".to_owned(), Some("max".to_owned())));
    }

    #[test]
    fn a_lower_tier_model_is_refused_and_the_message_lists_tier_and_higher_models() {
        let err = chosen_model(&[], Target::ClaudeCode, "mid", Some("haiku"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`haiku`") && err.contains("sonnet, opus"),
            "{err}"
        );
        assert!(!err.contains("use one of: sonnet, opus, haiku"), "{err}");
    }
}
