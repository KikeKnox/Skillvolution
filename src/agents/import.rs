use super::{
    FileState, Target, builtin, file_state,
    models::model_for,
    render::{REPORT_LINE, SKILLS_LINE},
    sync::front_pairs,
};
use crate::{
    project, skill_file,
    vault::{self, AgentMeta, EFFORTS, TIERS, TOOLS, Vault, validate_id},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Imported {
    pub id: String,
    /// A publishable AGENT.md.
    pub text: String,
    pub notes: Vec<String>,
}

/// AGENT.md text(s) from a Claude Code agent file, or a directory of them; a file that
/// cannot be imported is an `Err` entry, not a failure of the batch.
pub fn import(vault: &Vault, path: &Path) -> Result<Vec<(PathBuf, Result<Imported>)>> {
    let files = if path.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(path)
            .with_context(|| format!("read {}", path.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "md"))
            .collect();
        files.sort();
        files
    } else {
        vec![path.to_path_buf()]
    };
    ensure!(!files.is_empty(), "no *.md files in {}", path.display());
    Ok(files
        .into_iter()
        .map(|file| {
            let imported = import_file(vault, &file);
            (file, imported)
        })
        .collect())
}

fn abstract_tool(name: &str) -> Option<&'static str> {
    match name.split('(').next().unwrap_or(name).trim() {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Some("edit"),
        "Bash" => Some("shell"),
        "WebFetch" | "WebSearch" => Some("web"),
        "Read" | "Grep" | "Glob" => Some("read"),
        n if n.starts_with("mcp__") => Some("mcp"),
        _ => None,
    }
}

/// A skill listed on the `SKILLS_LINE`: id, pinned version and content hash, when shown.
type Pin = (String, Option<i64>, Option<String>);

/// Parses one item of the line: `id`, `id vN` or `id vN (#hash)`.
fn parse_pin(item: &str) -> Pin {
    let bare = || (item.to_owned(), None, None);
    let Some((id, rest)) = item.split_once(' ') else {
        return bare();
    };
    let (version, hash) = match rest.split_once(' ') {
        Some((v, h)) => (v, h.strip_prefix("(#").and_then(|h| h.strip_suffix(')'))),
        None => (rest, None),
    };
    match version.strip_prefix('v').and_then(|v| v.parse().ok()) {
        Some(version) => (id.to_owned(), Some(version), hash.map(str::to_owned)),
        None => bare(),
    }
}

/// Splits our `SKILLS_LINE` and `REPORT_LINE` out of `content`; each skill is an `id`, a
/// pinned `id vN` or `id vN (#hash)`.
pub(super) fn strip_skills_line(content: &str) -> (String, Vec<Pin>) {
    let mut skills = Vec::new();
    let kept: Vec<&str> = content
        .lines()
        .filter(|line| match line.trim_end().strip_prefix(SKILLS_LINE) {
            None if line.trim_end() == REPORT_LINE => false,
            Some(list) => {
                skills = list
                    .trim_end_matches('.')
                    .split(", ")
                    .map(parse_pin)
                    .collect();
                false
            }
            None => true,
        })
        .collect();
    (kept.join("\n").trim_end().to_owned(), skills)
}

fn import_file(vault: &Vault, path: &Path) -> Result<Imported> {
    let text = fs::read_to_string(path).context("read file")?;
    let file = skill_file::parse(&text);
    ensure!(file.problems.is_empty(), "{}", file.problems.join("; "));
    let mut notes = Vec::new();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let state = file_state(path)?;
    let marker = state.marker().cloned();
    let managed = marker.is_some();
    let edited = matches!(state, FileState::Edited(_));
    let mut vault_skills_scope = None;

    // Our own file: the abstract metadata comes from the vault (or the built-in), the
    // prompt and description from the file as it is now.
    let (id, meta, tags, scope) = if let Some(marker) = marker {
        let (meta, tags, scope) = match builtin(&marker.id) {
            Some(agent) => (agent.meta, Vec::new(), None),
            None => {
                let revision = vault.inspect(&marker.id, marker.version)?;
                let meta = revision
                    .meta
                    .with_context(|| format!("{} is not an agent in the vault", marker.id))?;
                let current = vault.published_version(&marker.id)?;
                if marker.version < current {
                    notes.push(format!(
                        "file is from v{}; the vault is at v{current} (metadata taken from v{})",
                        marker.version, marker.version
                    ));
                }
                vault_skills_scope = revision.scope.clone();
                (meta, revision.tags, revision.scope)
            }
        };
        (marker.id, meta, tags, scope)
    } else {
        ensure!(
            !front_pairs(&text).iter().any(|(key, _)| key == "mode")
                && !path.components().any(|c| c.as_os_str() == ".opencode"),
            "only Claude Code agent files can be imported"
        );
        let name = file.name.clone().unwrap_or_else(|| stem.to_owned());
        let id = if validate_id(&name).is_ok() {
            name
        } else {
            let id = project::key_from_dir(Path::new(&name))
                .with_context(|| format!("cannot derive an agent id from name `{name}`"))?;
            notes.push(format!("name `{name}` normalized to id `{id}`"));
            id
        };
        if !file.skills.is_empty() {
            notes.push(
                "native `skills:` dropped; vault skills come from the \"Before starting\" line"
                    .into(),
            );
        }
        let tier = tier_from_model(vault, file.model.as_deref(), &mut notes)?;
        let effort = match file.effort.clone() {
            Some(e) if EFFORTS.contains(&e.as_str()) => Some(e),
            Some(e) => {
                notes.push(format!("effort `{e}` is not valid; dropped"));
                None
            }
            None => None,
        };
        for key in ["permissionMode", "hooks", "mcpServers"] {
            if front_pairs(&text).iter().any(|(k, _)| k == key) {
                notes.push(format!("`{key}` is not imported; it is dropped"));
            }
        }
        let tools = claude_tools(&file, &mut notes);
        (
            id,
            AgentMeta {
                role: "subagent".into(),
                tier,
                effort,
                tools,
                skills: Vec::new(),
            },
            Vec::new(),
            None,
        )
    };

    let (content, line_skills) = strip_skills_line(&file.content);
    let mut meta = meta;
    // Our own file keeps the vault's `skills` (the line omits unavailable ones).
    if !managed && !line_skills.is_empty() {
        meta.skills = line_skills.into_iter().map(|(id, ..)| id).collect();
    } else if edited {
        let mut scratch = Vec::new();
        let mut differs = Vec::new();
        if claude_tools(&file, &mut scratch) != meta.tools {
            differs.push("tools");
        }
        if tier_from_model(vault, file.model.as_deref(), &mut scratch)? != meta.tier {
            differs.push("model");
        }
        if file.effort != meta.effort {
            differs.push("effort");
        }
        let mut expected = Vec::new();
        for skill in &meta.skills {
            if vault
                .skill_unavailable(skill, vault_skills_scope.as_deref())?
                .is_none()
            {
                expected.push(skill.clone());
            }
        }
        let in_file: Vec<String> = line_skills.into_iter().map(|(id, ..)| id).collect();
        if in_file != expected {
            differs.push("skills");
        }
        for field in differs {
            notes.push(format!(
                "`{field}` edit in the file not imported; set it in AGENT.md"
            ));
        }
    }
    let mut description = file
        .description
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if description.len() > 280 {
        let mut end = 280;
        while !description.is_char_boundary(end) {
            end -= 1;
        }
        description.truncate(end);
        notes.push("description truncated to 280 bytes".into());
    }
    let problems = vault::agent_section_problems(&content);
    for problem in problems {
        notes.push(if problem == "## Output contract" {
            "add a `## Output contract` section describing what the agent returns, then publish"
                .to_owned()
        } else {
            format!("section {problem} is out of order (Role, Procedure, Output contract, Limits); fix it before publishing")
        });
    }

    let text = skill_file::agent_md(
        &id,
        &description,
        &tags,
        scope.is_some().then_some("project"),
        &meta,
        &content,
    ) + "\n";
    Ok(Imported { id, text, notes })
}

/// The tier a Claude Code `model` maps to: exact match on the claude-code mapping, else
/// by family name, else `mid`.
fn tier_from_model(vault: &Vault, model: Option<&str>, notes: &mut Vec<String>) -> Result<String> {
    let Some(model) = model.filter(|m| *m != "inherit") else {
        notes.push("no model; tier set to mid".into());
        return Ok("mid".into());
    };
    let stored = vault.client_models()?;
    let lower = model.to_ascii_lowercase();
    let exact = TIERS
        .into_iter()
        .find(|tier| model_for(&stored, Target::ClaudeCode, tier).is_some_and(|(m, _)| m == model));
    let family = [("opus", "high"), ("sonnet", "mid"), ("haiku", "low")]
        .into_iter()
        .find(|(name, _)| lower.contains(name))
        .map(|(_, tier)| tier);
    Ok(match exact.or(family) {
        Some(tier) => tier.to_owned(),
        None => {
            notes.push(format!("model `{model}` is unknown; tier set to mid"));
            "mid".into()
        }
    })
}

/// Abstract tools of a Claude Code file's `tools` allowlist and `disallowedTools`;
/// `None` when every tool stays allowed.
fn claude_tools(file: &skill_file::SkillFile, notes: &mut Vec<String>) -> Option<Vec<String>> {
    let mut allowed: Vec<&str> = match &file.tools {
        Some(list) => {
            let mut allowed = vec!["read"];
            for name in list {
                if name.contains('(') && abstract_tool(name).is_some() {
                    notes.push(format!(
                        "tool `{name}` is scoped; imported as unrestricted `{}` access",
                        abstract_tool(name).unwrap_or_default()
                    ));
                }
                match abstract_tool(name) {
                    Some(tool) if !allowed.contains(&tool) => allowed.push(tool),
                    Some(_) => {}
                    None => notes.push(format!("tool `{name}` has no equivalent; ignored")),
                }
            }
            allowed
        }
        None => TOOLS.to_vec(),
    };
    let denied = file.disallowed_tools.as_deref().unwrap_or_default();
    for tool in denied.iter().filter_map(|n| abstract_tool(n)) {
        allowed.retain(|a| *a != tool || tool == "read");
    }
    for (tool, group) in [
        ("edit", &["Edit", "Write", "NotebookEdit"][..]),
        ("web", &["WebFetch", "WebSearch"][..]),
    ] {
        let hit = group
            .iter()
            .filter(|g| denied.iter().any(|d| d == *g))
            .count();
        if hit > 0 && hit < group.len() {
            notes.push(format!(
                "disallowedTools blocks only part of `{tool}`; `{tool}` treated as denied"
            ));
        }
    }
    (allowed.len() < TOOLS.len()).then(|| {
        TOOLS
            .into_iter()
            .filter(|t| allowed.contains(t))
            .map(str::to_owned)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_tools_maps_allowlists_and_partial_denials() {
        let file = skill_file::parse(
            "---\nname: a\ntools: Read, Bash, mcp__x__y\ndisallowedTools: Write\n---\nbody",
        );
        let mut notes = Vec::new();
        assert_eq!(
            claude_tools(&file, &mut notes),
            Some(vec!["read".into(), "shell".into(), "mcp".into()])
        );
        assert!(notes.iter().any(|n| n.contains("only part")), "{notes:?}");
    }
}
