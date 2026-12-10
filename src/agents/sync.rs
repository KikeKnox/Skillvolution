use super::{
    Agent, FileState, RETIRED_BUILTINS, Target, file_state,
    import::strip_skills_line,
    install::exclude_from_git,
    managed_files,
    plan::{
        backup_note, configured_targets, double_install_warning, expected_plan, install_scope,
        is_current, is_outdated,
    },
    resolve::{placement_error, resolve, same_dir, skill_warnings},
};
use crate::{
    setup::{self, ClientKind, Edit, Scope},
    skill_file,
    vault::{TOOLS, Vault, validate_id},
};
use anyhow::Result;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// How the skill pins of the installed file `old_text` differ from `agent`'s, ignoring
/// the skills in `skip` (already reported another way).
fn pin_changes(agent: &Agent, old_text: &str, skip: &[&str]) -> Vec<String> {
    let (_, pinned) = strip_skills_line(&skill_file::parse(old_text).content);
    let mut changes = Vec::new();
    for skill in &agent.meta.skills {
        if skip.contains(&skill.as_str()) {
            continue;
        }
        let was = pinned.iter().find(|(id, ..)| id == skill);
        let now = agent.skill_versions.iter().find(|(id, ..)| id == skill);
        match (was, now) {
            (Some((_, Some(was), _)), Some((_, new, _))) if was != new => {
                changes.push(format!("skill {skill} v{was} -> v{new}"));
            }
            (Some((_, Some(_), Some(was))), Some((_, new, hash))) if was != hash => {
                changes.push(format!("skill {skill} v{new} content changed"));
            }
            (Some((_, Some(_), _)), Some(_)) => {}
            (_, Some((_, new, _))) => changes.push(format!("skill {skill} now v{new}")),
            (Some(_), None) => {
                changes.push(format!("skill {skill} dropped (not available)"));
            }
            (None, None) => {}
        }
    }
    changes
}

/// What changed in permissions or prompt between the installed revision and `agent`.
fn flags(vault: &Vault, old: i64, agent: &Agent, old_text: &str) -> Vec<String> {
    // Skills are pinned in the body, so a new skill version (or new content under the
    // same number) rewrites the file even when the agent's own revision did not change.
    let flag = |changes: Vec<String>| -> Vec<String> {
        changes.into_iter().map(|c| format!("  ! {c}")).collect()
    };
    let mut pins = flag(pin_changes(agent, old_text, &[]));
    if old == agent.version {
        return pins;
    }
    let Ok(previous) = vault.inspect(&agent.id, old) else {
        pins.push(format!(
            "  ! previous revision v{old} unavailable; review the new prompt and tools"
        ));
        return pins;
    };
    let mut flags = Vec::new();
    match &previous.meta {
        None => flags.append(&mut pins),
        Some(previous_meta) => {
            if previous_meta.tier != agent.meta.tier {
                flags.push(format!(
                    "  ! tier changed: {} -> {}",
                    previous_meta.tier, agent.meta.tier
                ));
            }
            let (old, new) = (&previous_meta.skills, &agent.meta.skills);
            let added: Vec<&str> = new
                .iter()
                .filter(|s| !old.contains(s))
                .map(String::as_str)
                .collect();
            let removed: Vec<&str> = old
                .iter()
                .filter(|s| !new.contains(s))
                .map(String::as_str)
                .collect();
            if !added.is_empty() {
                flags.push(format!("  ! skills added: {}", added.join(", ")));
            }
            if !removed.is_empty() {
                flags.push(format!("  ! skills removed: {}", removed.join(", ")));
            }
            flags.extend(flag(pin_changes(agent, old_text, &added)));
            let widened: Vec<&str> = TOOLS
                .into_iter()
                .filter(|t| agent.meta.allows(t) && !previous_meta.allows(t))
                .collect();
            if !widened.is_empty() {
                flags.push(format!("  ! tools widened: {}", widened.join(", ")));
            }
        }
    }
    if previous.content.trim_end() != agent.content.trim_end() && agent.meta.allows("shell") {
        flags.push("  ! prompt changed on an agent with shell access".into());
    }
    flags
}

/// Whether going from installed revision `old` to `agent` widens what the agent may do in a
/// way `flags` reports and the user should see before the file is rewritten unattended: a
/// tier change, added skills or widened tools, or a previous revision that cannot be
/// compared against.
fn needs_review(vault: &Vault, old: i64, agent: &Agent) -> bool {
    if old == agent.version {
        return false;
    }
    let Ok(previous) = vault.inspect(&agent.id, old) else {
        return true;
    };
    let Some(previous) = &previous.meta else {
        return false;
    };
    previous.tier != agent.meta.tier
        || agent
            .meta
            .skills
            .iter()
            .any(|s| !previous.skills.contains(s))
        || TOOLS
            .into_iter()
            .any(|t| agent.meta.allows(t) && !previous.allows(t))
}

/// The top-level frontmatter keys of `text` with their values; the indented lines of a
/// block (OpenCode's `permission:`) are joined into the key's value.
pub(super) fn front_pairs(text: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for line in text
        .lines()
        .skip(1)
        .take_while(|line| line.trim_end() != "---")
    {
        if line.starts_with(' ') {
            if let Some((_, value)) = pairs.last_mut() {
                if !value.is_empty() {
                    value.push_str(", ");
                }
                value.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            pairs.push((key.to_owned(), value.trim().to_owned()));
        }
    }
    pairs
}

/// Why `new` differs from `old` when the version did not change: the frontmatter keys
/// (model, effort, tools, permissions) whose value moved, then the skill pins that did.
fn rendering_changes(agent: &Agent, old: &str, new: &str) -> Vec<String> {
    let (before, after) = (front_pairs(old), front_pairs(new));
    let mut changes = Vec::new();
    for (key, value) in &after {
        match before.iter().find(|(k, _)| k == key) {
            Some((_, was)) if was == value => {}
            Some((_, was)) => changes.push(format!("{key} {was} -> {value}")),
            None => changes.push(format!("{key} added: {value}")),
        }
    }
    for (key, was) in &before {
        if !after.iter().any(|(k, _)| k == key) {
            changes.push(format!("{key} removed (was {was})"));
        }
    }
    changes.extend(pin_changes(agent, old, &[]));
    if changes.is_empty() {
        changes.push("rendering changed".into());
    }
    changes
}

/// The paths `edits` write and the paths they delete, for the `.git/info/exclude` lines.
fn touched_paths(edits: &[Edit]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (writes, deletes): (Vec<&Edit>, Vec<&Edit>) = edits
        .iter()
        .partition(|edit| matches!(edit, Edit::Write(..)));
    let paths = |edits: Vec<&Edit>| edits.into_iter().map(|e| e.path().to_path_buf()).collect();
    (paths(writes), paths(deletes))
}

/// Regenerates our unedited files from the vault. Without `apply` it only reports. With
/// `force`, hand-edited managed files are regenerated too, after a backup.
pub fn sync(
    vault: &Vault,
    project_key: Option<&str>,
    project_dir: Option<&Path>,
    apply: bool,
    force: bool,
) -> Result<Vec<String>> {
    Ok(sync_with_changes(vault, project_key, project_dir, apply, force)?.0)
}

/// `sync`, also returning the files it rewrote (none on a dry run).
pub fn sync_with_changes(
    vault: &Vault,
    project_key: Option<&str>,
    project_dir: Option<&Path>,
    apply: bool,
    force: bool,
) -> Result<(Vec<String>, Vec<AgentChange>)> {
    let models = vault.client_models()?;
    let mut changes = Vec::new();
    let (mut lines, mut edits, mut unchanged, mut backups) =
        (Vec::new(), Vec::new(), 0, Vec::new());
    let mut warned = Vec::new();
    for target in configured_targets(project_dir) {
        let name = target.display_name();
        for (path, state) in managed_files(&target.dir(project_dir)?) {
            let (FileState::Managed(marker) | FileState::Edited(marker)) = &state else {
                continue;
            };
            let id = &marker.id;
            let edited = matches!(state, FileState::Edited(_));
            if RETIRED_BUILTINS.contains(&id.as_str()) {
                if edited {
                    lines.push(format!("[retired] {name} {id}: {RETIRED_EDITED}"));
                } else {
                    let outcome = if apply { "removed" } else { "would be removed" };
                    lines.push(format!(
                        "[retired] {name} {id}: built-in agent retired; {outcome}"
                    ));
                    edits.push(Edit::Delete(path));
                    changes.push(AgentChange {
                        kind: "agent_remove",
                        target,
                        id: id.clone(),
                        version: None,
                    });
                }
                continue;
            }
            if edited && !force {
                lines.push(format!(
                    "[edited] {name} {id}: edited by hand; skipped (`--apply --force` overwrites it after a backup)"
                ));
                continue;
            }
            let agent = match resolve(vault, id, project_key) {
                Ok(agent) => agent,
                Err(e) => {
                    lines.push(format!("[missing] {name} {id}: {e:#}"));
                    continue;
                }
            };
            if !warned.contains(id) {
                warned.push(id.clone());
                lines.extend(skill_warnings(vault, &agent));
            }
            if agent.deprecated {
                lines.push(format!(
                    "[deprecated] {name} {id}: deprecated in the vault; left as is"
                ));
                continue;
            }
            if let Some(problem) = placement_error(target, &agent, project_dir) {
                lines.push(format!("[refused] {name} {id}: {problem}"));
                continue;
            }
            let plan = expected_plan(&models, target, &agent, project_dir, Some(marker))?;
            if !edited && is_current(marker, agent.version, &plan) {
                unchanged += 1;
                lines.push(format!("[ok] {name} {id} v{}", agent.version));
                lines.extend(double_install_warning(target, id, project_dir));
                continue;
            }
            let old = fs::read_to_string(&path).unwrap_or_default();
            if edited {
                lines.push(format!(
                    "[update] {name} {id} v{}: edited by hand; overwritten with v{} ({})",
                    marker.version,
                    agent.version,
                    backup_note(&path)
                ));
                backups.push(path.clone());
            } else if marker.version == agent.version {
                lines.push(format!(
                    "[update] {name} {id} v{}: {}",
                    marker.version,
                    rendering_changes(&agent, &old, &plan.text).join("; ")
                ));
            } else {
                lines.push(format!(
                    "[update] {name} {id} v{} -> v{}",
                    marker.version, agent.version
                ));
            }
            lines.extend(flags(vault, marker.version, &agent, &old));
            lines.extend(plan.warnings.iter().map(|w| format!("  warning: {w}")));
            lines.extend(double_install_warning(target, id, project_dir));
            changes.push(AgentChange {
                kind: "agent_update",
                target,
                id: id.clone(),
                version: Some(agent.version),
            });
            edits.push(Edit::Write(plan.path, plan.text));
        }
    }
    let (written, deleted) = touched_paths(&edits);
    let (updates, removals) = (written.len(), deleted.len());
    if apply {
        setup::validate_edits(&edits)?;
        backups
            .iter()
            .try_for_each(|path| setup::backup_file(path))?;
        setup::write_all(edits)?;
        lines.extend(exclude_from_git(project_dir, &written, true));
        exclude_from_git(project_dir, &deleted, false);
        lines.push(format!("{updates} file(s) updated, {unchanged} unchanged."));
    } else {
        lines.push(format!("{unchanged} unchanged."));
        if updates > 0 {
            lines.push(format!(
                "dry run: re-run with --apply to write {updates} file(s)"
            ));
        }
        if removals > 0 {
            lines.push(format!(
                "dry run: re-run with --apply to remove {removals} retired file(s)"
            ));
        }
    }
    if !apply {
        changes.clear();
    }
    Ok((lines, changes))
}

/// The directories a session start looks after for `target`: the project's (when it is
/// not the per-user one, e.g. a repository at $HOME) with `project_dir`, then the
/// per-user one with `None`.
pub(crate) fn session_levels(
    target: Target,
    project_dir: Option<&Path>,
) -> Vec<(PathBuf, Option<&Path>)> {
    let Ok(user_dir) = target.dir(None) else {
        return Vec::new();
    };
    let project = project_dir.and_then(|dir| {
        target
            .dir(Some(dir))
            .ok()
            .filter(|d| !same_dir(d, &user_dir))
            .map(|d| (d, Some(dir)))
    });
    project.into_iter().chain([(user_dir, None)]).collect()
}

/// Why a hand-edited copy of a retired built-in agent stays; shared by `sync` and `doctor`.
pub(crate) const RETIRED_EDITED: &str = "edited by hand; left in place, delete it if unused";

/// What a session-start refresh did.
#[derive(Debug, Default)]
pub struct Refresh {
    /// Each file rewritten, with its scope (`project` or `global`).
    pub updated: Vec<(AgentChange, &'static str)>,
    /// Each retired built-in agent file deleted (`agent_remove`), with its scope.
    pub retired: Vec<(AgentChange, &'static str)>,
    /// The agents left at their installed version because `sync` flags the new one for
    /// review (`needs_review`): client, id and the vault's version, once per client.
    pub needs_review: Vec<(Target, String, i64)>,
}

/// Session-start refresh: rewrites, with `expected_plan`, the managed agent files of the
/// project and the per-user directories (every client) that `is_outdated`. Hand-edited
/// and foreign files are never touched, nor files whose agent is gone, deprecated or
/// misplaced, nor a new version that changes the tier, adds skills or widens the tools
/// (`needs_review`: those wait for `agents sync`). Unedited copies of the retired built-in
/// agents are deleted.
pub fn refresh_outdated(
    vault: &Vault,
    project_key: Option<&str>,
    project_dir: Option<&Path>,
) -> Result<Refresh> {
    let models = vault.client_models()?;
    let mut refresh = Refresh::default();
    for target in Target::all() {
        for (dir, level) in session_levels(target, project_dir) {
            let key = level.and(project_key);
            let mut edits = Vec::new();
            for (path, state) in managed_files(&dir) {
                let FileState::Managed(marker) = &state else {
                    continue;
                };
                if RETIRED_BUILTINS.contains(&marker.id.as_str()) {
                    edits.push(Edit::Delete(path));
                    refresh.retired.push((
                        AgentChange {
                            kind: "agent_remove",
                            target,
                            id: marker.id.clone(),
                            version: None,
                        },
                        install_scope(target, level),
                    ));
                    continue;
                }
                let Ok(agent) = resolve(vault, &marker.id, key) else {
                    continue;
                };
                if agent.deprecated || placement_error(target, &agent, level).is_some() {
                    continue;
                }
                if !is_outdated(&models, target, &agent, level, &state) {
                    continue;
                }
                if needs_review(vault, marker.version, &agent) {
                    let held = (target, agent.id.clone(), agent.version);
                    if !refresh.needs_review.contains(&held) {
                        refresh.needs_review.push(held);
                    }
                    continue;
                }
                let plan = expected_plan(&models, target, &agent, level, Some(marker))?;
                edits.push(Edit::Write(plan.path, plan.text));
                refresh.updated.push((
                    AgentChange {
                        kind: "agent_update",
                        target,
                        id: agent.id.clone(),
                        version: Some(agent.version),
                    },
                    install_scope(target, level),
                ));
            }
            if edits.is_empty() {
                continue;
            }
            let (written, deleted) = touched_paths(&edits);
            setup::validate_edits(&edits)?;
            setup::write_all(edits)?;
            exclude_from_git(level, &written, true);
            exclude_from_git(level, &deleted, false);
        }
    }
    Ok(refresh)
}

/// Deletes the project copies of `ids` that are managed (never hand-edited) and whose
/// client already has our copy in its per-user directory, with their
/// `.git/info/exclude` lines: what a promoted agent's project copies become.
pub fn retire_project_copies(ids: &[String], project_dir: &Path) -> Result<Vec<AgentChange>> {
    let (mut edits, mut changes) = (Vec::new(), Vec::new());
    for target in Target::all() {
        let Some((dir, _)) = session_levels(target, Some(project_dir))
            .into_iter()
            .find(|(_, level)| level.is_some())
        else {
            continue;
        };
        let user_dir = target.dir(None)?;
        for id in ids {
            validate_id(id)?;
            let path = dir.join(format!("{id}.md"));
            let per_user = file_state(&user_dir.join(format!("{id}.md")))?;
            if per_user.marker().is_some() && matches!(file_state(&path)?, FileState::Managed(_)) {
                edits.push(Edit::Delete(path));
                changes.push(AgentChange {
                    kind: "agent_remove",
                    target,
                    id: id.clone(),
                    version: None,
                });
            }
        }
    }
    let deleted: Vec<PathBuf> = edits.iter().map(|e| e.path().to_path_buf()).collect();
    setup::write_all(edits)?;
    exclude_from_git(Some(project_dir), &deleted, false);
    Ok(changes)
}

/// One agent file written or removed, for the `agent_*` usage events.
///
/// Classification: a file that did not exist, or a foreign (not generated) one that
/// `--force` replaced, is an `agent_install` (a managed file now exists where none did);
/// replacing a managed or hand-edited generated file is an `agent_update`. `version` is
/// the version written (`None` for a removal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChange {
    pub kind: &'static str,
    pub target: Target,
    pub id: String,
    pub version: Option<i64>,
}

/// Records an `agent_install`, `agent_update` or `agent_remove` event for each of
/// `changes`. `scope` is `global` or `project`.
pub fn log_agent_events(
    vault: &Vault,
    changes: &[AgentChange],
    scope: &str,
    project: Option<&str>,
) {
    for change in changes {
        vault.log_event(
            crate::vault::Event::new(change.kind)
                .client(Some(change.target.kind()))
                .project(project)
                .subject(&change.id, change.version)
                .data(serde_json::json!({"scope": scope})),
        );
    }
}

/// A note for `setup --remove`: managed agent files its client leaves in `scope`.
pub(crate) fn left_behind_note(kind: ClientKind, scope: Scope) -> Option<String> {
    let target = Target::from_kind(kind)?;
    let dir = target
        .dir(match scope {
            Scope::Project { dir, .. } => Some(dir),
            Scope::Global => None,
        })
        .ok()?;
    let ids: Vec<String> = managed_files(&dir)
        .iter()
        .filter_map(|(_, state)| state.marker().map(|m| m.id.clone()))
        .collect();
    (!ids.is_empty()).then(|| {
        format!(
            "managed agent files were left in {} ({}); remove them with `skillvolution agents remove <id>`",
            dir.display(),
            ids.join(", ")
        )
    })
}
