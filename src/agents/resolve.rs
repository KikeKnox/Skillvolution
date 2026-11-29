use super::{BUILTIN_VERSION, BUILTINS, Target, render::fnv8};
use crate::{
    project, skill_file,
    vault::{self, AgentMeta, Vault},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Agent {
    pub id: String,
    pub version: i64,
    pub description: String,
    pub content: String,
    pub meta: AgentMeta,
    pub deprecated: bool,
    /// Project key for a project-scoped vault agent; `None` for global ones and built-ins.
    pub scope: Option<String>,
    /// The published version and a short content hash of each of `meta.skills` visible
    /// from the agent's scope when it was resolved; a skill that is not available has no
    /// entry and is left out of the file. Rendered as `id vN (#hash)`.
    pub skill_versions: Vec<(String, i64, String)>,
}

/// Why a project-scoped `agent` cannot be written to `project_dir` for `target`: the
/// directory is the per-user one (e.g. the working directory is $HOME, so writing would
/// leak it to every project) or belongs to another project.
pub(super) fn placement_error(
    target: Target,
    agent: &Agent,
    project_dir: Option<&Path>,
) -> Option<String> {
    let scope = agent.scope.as_deref()?;
    let user_dir = target.dir(project_dir).ok()?;
    if same_dir(&user_dir, &target.dir(None).ok()?) {
        return Some(format!(
            "{} is project-scoped; run inside the project repository",
            agent.id
        ));
    }
    let dir = project_dir?;
    (project::detect(dir).as_deref() != Some(scope)).then(|| {
        format!(
            "{} is scoped to project {scope}; run this from inside {scope}",
            agent.id
        )
    })
}

/// The path with its nearest existing ancestor canonicalized (so a symlinked $HOME
/// compares equal to its target) and the not-yet-created tail re-appended.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        if let Ok(real) = fs::canonicalize(current) {
            return tail.iter().rev().fold(real, |acc, name| acc.join(name));
        }
        match (current.file_name(), current.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name.to_owned());
                current = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || canonical(a) == canonical(b)
}

pub fn builtin_source(id: &str) -> Option<&'static str> {
    BUILTINS
        .iter()
        .find(|(builtin, _)| *builtin == id)
        .map(|(_, text)| *text)
}

pub fn builtin(id: &str) -> Option<Agent> {
    let file = skill_file::parse(builtin_source(id)?);
    let meta = file.agent_meta();
    Some(Agent {
        id: id.to_owned(),
        version: BUILTIN_VERSION,
        description: file.description?,
        content: file.content,
        meta,
        deprecated: false,
        scope: None,
        skill_versions: Vec::new(),
    })
}

/// A built-in, else the vault agent `id` visible from `project`.
pub fn resolve(vault: &Vault, id: &str, project: Option<&str>) -> Result<Agent> {
    if let Some(agent) = builtin(id) {
        return Ok(agent);
    }
    if let Some(reason) = vault::reserved_agent_id(id) {
        bail!("agent id {id} is reserved: {reason}");
    }
    let view = vault
        .get(id, None, project)
        .map_err(|_| anyhow::anyhow!("no published agent {id} is visible from this project"))?;
    ensure!(view.kind == "agent", "{id} is a skill, not an agent");
    let meta = view.meta.context("agent revision without metadata")?;
    let mut skill_versions = Vec::new();
    for skill in &meta.skills {
        if vault
            .skill_unavailable(skill, view.scope.as_deref())?
            .is_none()
        {
            let version = vault.published_version(skill)?;
            let hash = fnv8(vault.inspect(skill, version)?.content.as_bytes());
            skill_versions.push((skill.clone(), version, hash));
        }
    }
    Ok(Agent {
        id: view.id,
        version: view.version,
        description: view.description,
        content: view.content,
        meta,
        deprecated: view.deprecated,
        scope: view.scope,
        skill_versions,
    })
}

/// `[warning]` lines for the vault skills `agent` references that are not available from
/// the agent's own scope.
pub(super) fn skill_warnings(vault: &Vault, agent: &Agent) -> Vec<String> {
    agent
        .meta
        .skills
        .iter()
        .filter_map(|skill| {
            if let Some(reason) = vault
                .skill_unavailable(skill, agent.scope.as_deref())
                .ok()
                .flatten()
            {
                return Some(format!(
                    "[warning] agent {}: skill {skill} is not available ({reason})",
                    agent.id
                ));
            }
            vault
                .skill_deprecated(skill)
                .ok()?
                .then(|| format!("[warning] agent {}: skill {skill} is deprecated", agent.id))
        })
        .collect()
}
