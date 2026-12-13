use super::{
    Agent, FileState, Marker, Target, file_state,
    models::{allowed_models, model_for},
    render::{hash8, render_pinned},
    resolve::same_dir,
};
use crate::{
    clients::ModelChoice,
    project,
    setup::{self, MANAGED_MARKER},
    vault::{ClientModel, validate_id},
};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Whether the installed file with `marker` is already exactly `plan` of an agent at
/// `version` (content, version and pin).
pub(super) fn is_current(marker: &Marker, version: i64, plan: &Plan) -> bool {
    marker.version == version && marker.hash == hash8(&plan.text) && marker.pin == plan.pin
}

/// A file to write for one client.
pub(super) struct Plan {
    pub(super) target: Target,
    pub(super) path: PathBuf,
    pub(super) text: String,
    /// The model pinned in its marker.
    pub(super) pin: Option<String>,
    pub(super) warnings: Vec<String>,
}

pub(super) fn plan(
    target: Target,
    agent: &Agent,
    project_dir: Option<&Path>,
    model: Option<ModelChoice>,
    pin: Option<String>,
) -> Result<Plan> {
    let (text, warnings) = render_pinned(target, agent, model, pin.as_deref());
    Ok(Plan {
        target,
        path: target.dir(project_dir)?.join(format!("{}.md", agent.id)),
        text,
        pin,
        warnings,
    })
}

/// The file `agent` should have for `target` given the installed file's `marker`: the
/// model pinned there while it is still an enabled model of the tier or a higher one, else the tier's best
/// (with a warning when a pin is dropped). What `sync` writes and `search_agents` compares
/// against; the one place that decides what an installed file is expected to be.
pub(super) fn expected_plan(
    models: &[ClientModel],
    target: Target,
    agent: &Agent,
    project_dir: Option<&Path>,
    marker: Option<&Marker>,
) -> Result<Plan> {
    let tier = &agent.meta.tier;
    let Some(pin) = marker.and_then(|m| m.pin.as_deref()) else {
        return plan(
            target,
            agent,
            project_dir,
            model_for(models, target, tier),
            None,
        );
    };
    if let Some(found) = allowed_models(models, target, tier)
        .into_iter()
        .find(|m| m.model == pin)
    {
        let model = Some((found.model, found.effort));
        return plan(target, agent, project_dir, model, Some(pin.to_owned()));
    }
    let mut fallback = plan(
        target,
        agent,
        project_dir,
        model_for(models, target, tier),
        None,
    )?;
    fallback.warnings.insert(
        0,
        format!(
            "pinned model {pin} is no longer enabled for {} {tier} or higher; using the tier's preferred model",
            target.display_name()
        ),
    );
    Ok(fallback)
}

/// Whether the installed file in `state` lags `agent`: a managed file that differs from
/// `expected_plan`, or a hand-edited one carrying an older version.
pub fn is_outdated(
    models: &[ClientModel],
    target: Target,
    agent: &Agent,
    project_dir: Option<&Path>,
    state: &FileState,
) -> bool {
    match state {
        FileState::Managed(marker) => {
            expected_plan(models, target, agent, project_dir, Some(marker))
                .is_ok_and(|plan| !is_current(marker, agent.version, &plan))
        }
        FileState::Edited(marker) => marker.version < agent.version,
        _ => false,
    }
}

/// `global` when `target`'s files for `project_dir` land in its per-user directory (no
/// project, or the project is that directory's owner such as $HOME), else `project`: the
/// scope `agent_*` events record.
pub fn install_scope(target: Target, project_dir: Option<&Path>) -> &'static str {
    let per_user = match (project_dir, target.dir(None)) {
        (None, _) => true,
        (Some(dir), Ok(user)) => target.dir(Some(dir)).is_ok_and(|d| same_dir(&d, &user)),
        (Some(_), Err(_)) => false,
    };
    if per_user { "global" } else { "project" }
}

/// The clients with subagents set up per user or, with `project_dir`, in that project.
pub fn configured_targets(project_dir: Option<&Path>) -> Vec<Target> {
    Target::all()
        .filter(|t| setup::client_configured(t.kind(), project_dir))
        .collect()
}

/// Claude Code's agent directories for a hook: the project's (when known), then the
/// per-user one.
pub fn claude_agent_dirs(project_dir: Option<&Path>) -> Vec<PathBuf> {
    [project_dir, None]
        .into_iter()
        .filter_map(|dir| Target::ClaudeCode.dir(dir).ok())
        .collect()
}

/// The version in the marker of the file we generated for agent `id` in the first of
/// `dirs` that has one (edited or not; the same test the OpenCode plugin's
/// `managedAgentVersion` applies, which also rejects `sv-` ids), or `None` when no directory
/// holds one. Rust does not reject `sv-` here: `reminder.rs` first checks that `id` is a
/// vault agent, which a reserved id never is.
pub fn managed_agent_version(dirs: &[PathBuf], id: &str) -> Option<i64> {
    if validate_id(id).is_err() {
        return None;
    }
    dirs.iter().find_map(|dir| {
        let state = file_state(&dir.join(format!("{id}.md"))).ok()?;
        state.marker().map(|m| m.version)
    })
}

/// Where the managed copy of `id` for the other level (user when `project_dir` is a
/// project, the working directory's project otherwise) lives, if there is one.
fn other_level_copy(target: Target, id: &str, project_dir: Option<&Path>) -> Option<PathBuf> {
    let other_dir = match project_dir {
        Some(_) => target.dir(None).ok()?,
        None => {
            let cwd = std::env::current_dir().ok()?;
            target.dir(Some(&project::repo_dir(&cwd)?)).ok()?
        }
    };
    if same_dir(&other_dir, &target.dir(project_dir).ok()?) {
        return None;
    }
    let path = other_dir.join(format!("{id}.md"));
    file_state(&path)
        .ok()
        .is_some_and(|state| state.marker().is_some())
        .then_some(path)
}

pub(super) fn double_install_warning(
    target: Target,
    id: &str,
    project_dir: Option<&Path>,
) -> Option<String> {
    let path = other_level_copy(target, id, project_dir)?;
    let name = target.display_name();
    Some(format!(
        "[warning] {name} {id}: also installed at {}; {name} merges the user-level and project files of the same name, so one can inherit settings from the other. Keep only one (`skillvolution agents remove {id}`, with or without --global)",
        path.display()
    ))
}

pub(super) fn contains_marker(bytes: &[u8]) -> bool {
    let needle = MANAGED_MARKER.as_bytes();
    bytes.windows(needle.len()).any(|w| w == needle)
}

pub(super) fn backup_note(path: &Path) -> String {
    let mut name = path.as_os_str().to_owned();
    name.push(".skillvolution.bak");
    format!("previous file kept as {}", PathBuf::from(name).display())
}
