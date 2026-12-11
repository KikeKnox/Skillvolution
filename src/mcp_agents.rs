//! The MCP agent tools behind `search_agents`, `install_agent` and `list_models`. None of
//! them returns an agent's body: the orchestrator delegates to the installed file, so the
//! prompt never passes through its context.

use crate::{
    agents::{self, FileState, InstallOptions, Target, TierModel},
    clients::{Caps, ClientKind, ModelRefFormat},
    vault::{ClientModel, TIERS, Vault},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

/// What the server knows about where it runs.
pub struct Scope<'a> {
    /// Project key for vault visibility and events.
    pub project: Option<&'a str>,
    /// The directory project agent files go in.
    pub project_dir: &'a Path,
    /// The client running the server (`serve --client`), if setup said.
    pub client: Option<ClientKind>,
}

/// Why `kind` gets no agents: it has no subagents.
fn no_subagents(kind: ClientKind) -> String {
    format!(
        "this client has no subagents: {} cannot delegate to agent files; agent tools work for {}",
        kind.display_name(),
        Target::all()
            .map(Target::display_name)
            .collect::<Vec<_>>()
            .join(" and ")
    )
}

/// The subagent client for `kind`, or why it has none.
fn target_of(kind: ClientKind) -> Result<Target> {
    Target::from_kind(kind).with_context(|| no_subagents(kind))
}

/// The server's client when it is known to have no subagents. The agent tools answer such
/// a client successfully with a note (`evolution` sends every client to `search_agents`),
/// so the call is not recorded as an `mcp_error`.
pub fn without_subagents(scope: &Scope) -> Option<ClientKind> {
    scope
        .client
        .filter(|kind| Target::from_kind(*kind).is_none())
}

/// The agents visible from the project whose id, description or tier match a word of
/// `query` (all of them for an empty query), best match first, with where each is installed and whether that copy is outdated.
pub fn search(vault: &Vault, scope: &Scope, query: &str, limit: i64, offset: i64) -> Result<Value> {
    check_page(limit, offset)?;
    ensure!(
        query.len() <= 512 && !query.contains('\0'),
        "query must be at most 512 UTF-8 bytes without NUL"
    );
    if let Some(kind) = without_subagents(scope) {
        return Ok(no_subagents_answer(kind, "lexical"));
    }
    let hits = lexical_matches(vault, scope.project, query)?
        .into_iter()
        .map(|agent| (None, agent))
        .collect();
    page(vault, scope, hits, limit, offset, "lexical")
}

/// The agents visible from `project` whose id, description or tier contain a whole word of `query` (case-insensitive)
/// (all of them for an empty query), best match first.
pub fn lexical_matches(
    vault: &Vault,
    project: Option<&str>,
    query: &str,
) -> Result<Vec<agents::Agent>> {
    let ids: Vec<String> = vault
        .all_visible(project, "agent")?
        .into_iter()
        .map(|agent| agent.id)
        .collect();
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut hits = Vec::new();
    for id in ids {
        let Ok(agent) = agents::resolve(vault, &id, project) else {
            continue;
        };
        let text = format!("{} {} {}", agent.id, agent.description, agent.meta.tier).to_lowercase();
        let words: std::collections::HashSet<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let score = terms.iter().filter(|t| words.contains(t.as_str())).count();
        if terms.is_empty() || score > 0 {
            hits.push((score, agent));
        }
    }
    // Stable: equal scores keep vault order.
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    Ok(hits.into_iter().map(|(_, agent)| agent).collect())
}

/// The vault agents System 1 scored (`scores`: id and score, already filtered and best
/// first).
pub fn search_scored(
    vault: &Vault,
    scope: &Scope,
    scores: &[(String, f64)],
    limit: i64,
    offset: i64,
) -> Result<Value> {
    check_page(limit, offset)?;
    let hits = scores
        .iter()
        .filter_map(|(id, score)| {
            let agent = agents::resolve(vault, id, scope.project).ok()?;
            Some((Some(*score), agent))
        })
        .collect();
    page(vault, scope, hits, limit, offset, "system1")
}

fn check_page(limit: i64, offset: i64) -> Result<()> {
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    ensure!(offset >= 0, "offset must be nonnegative");
    Ok(())
}

fn no_subagents_answer(kind: ClientKind, engine: &str) -> Value {
    json!({
        "has_more": false,
        "agents": [],
        "total": 0,
        "note": no_subagents(kind),
        "engine": engine,
    })
}

/// One page of `hits` (each with its System 1 score, if it has one) with where each agent
/// is installed.
fn page(
    vault: &Vault,
    scope: &Scope,
    hits: Vec<(Option<f64>, agents::Agent)>,
    limit: i64,
    offset: i64,
    engine: &str,
) -> Result<Value> {
    let (limit, offset) = (limit as usize, offset as usize);
    let targets: Vec<Target> = match scope.client {
        Some(kind) => vec![target_of(kind)?],
        None => Target::all().collect(),
    };
    let total = hits.len();
    let models = vault.client_models()?;
    let agents: Vec<Value> = hits
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(score, agent)| {
            let (installed, outdated) = install_state(&models, &targets, scope.project_dir, &agent);
            let mut entry = json!({
                "id": agent.id,
                "version": agent.version,
                "tier": agent.meta.tier,
                "description": agent.description,
                "installed": installed,
                "outdated": outdated,
            });
            if let Some(score) = score {
                entry["score"] = json!(score);
            }
            entry
        })
        .collect();
    Ok(json!({
        "has_more": offset + agents.len() < total,
        "agents": agents,
        "total": total,
        "engine": engine,
    }))
}

/// Where `agent` has a generated file for `targets`: `local` (the project), `global`
/// (per user), `both` or `no`; and whether any of them is outdated (`agents::is_outdated`:
/// a managed file `sync` would rewrite, a hand-edited one of an older version).
fn install_state(
    models: &[ClientModel],
    targets: &[Target],
    project_dir: &Path,
    agent: &agents::Agent,
) -> (&'static str, bool) {
    let (mut local, mut global, mut outdated) = (false, false, false);
    for &target in targets {
        let Ok(user_dir) = target.dir(None) else {
            continue;
        };
        let project = target
            .dir(Some(project_dir))
            .ok()
            .filter(|dir| !agents::same_dir(dir, &user_dir));
        for (dir, is_local) in [(project, true), (Some(user_dir), false)] {
            let Some(dir) = dir else { continue };
            let path = dir.join(format!("{}.md", agent.id));
            let Ok(state @ (FileState::Managed(_) | FileState::Edited(_))) =
                agents::file_state(&path)
            else {
                continue;
            };
            if is_local {
                local = true;
            } else {
                global = true;
            }
            let at = is_local.then_some(project_dir);
            outdated |= agents::is_outdated(models, target, agent, at, &state);
        }
    }
    let installed = match (local, global) {
        (true, true) => "both",
        (true, false) => "local",
        (false, true) => "global",
        (false, false) => "no",
    };
    (installed, outdated)
}

/// The capabilities to describe for `kind`: those of its stored version alone (no label),
/// or, when no version is stored and its version ranges differ, every range's with the
/// range's label (`1.x`), newest first, so the answer holds whichever is installed.
fn described_caps(vault: &Vault, kind: ClientKind) -> Result<Vec<(Option<String>, &'static Caps)>> {
    let ranges = kind.spec().versions.ranges;
    if ranges.len() == 1 || vault.client_version(kind)?.is_some() {
        return Ok(vec![(None, vault.client_caps(kind)?)]);
    }
    Ok(ranges
        .iter()
        .rev()
        .map(|range| (Some(range.label()), &range.caps))
        .collect())
}

/// Installs agent `id` in the project, for the server's client (every configured client
/// without one), as `agents add` does, and records the `agent_*` events. One line per
/// client: path, version, how to delegate, and whether the client must restart.
pub fn install(vault: &Vault, scope: &Scope, id: &str, model: Option<&str>) -> Result<Value> {
    if let Some(kind) = without_subagents(scope) {
        return Ok(json!({
            "result": format!("{id} was not installed: {}", no_subagents(kind)),
            "restart_needed": false,
            "notes": [],
        }));
    }
    let options = InstallOptions {
        force: false,
        client: scope.client.map(target_of).transpose()?,
        model,
    };
    let ids = [id.to_owned()];
    let report = agents::install(
        vault,
        &ids,
        scope.project,
        Some(scope.project_dir),
        &options,
    )?;
    // Files can land in a per-user directory (a server started in $HOME): those are
    // global installs, recorded without a project like `agents add --global`.
    for target in Target::all() {
        let changes: Vec<_> = report
            .changes
            .iter()
            .filter(|c| c.target == target)
            .cloned()
            .collect();
        let scope_name = agents::install_scope(target, Some(scope.project_dir));
        let project = (scope_name == "project").then_some(scope.project).flatten();
        agents::log_agent_events(vault, &changes, scope_name, project);
    }
    if report.files.is_empty() {
        bail!("{id} was not installed: {}", report.lines.join("; "));
    }
    let mut parts = Vec::new();
    let mut restart_needed = false;
    for file in &report.files {
        let name = file.target.display_name();
        let described = described_caps(vault, file.target.kind())?;
        let path = file
            .path
            .strip_prefix(scope.project_dir)
            .unwrap_or(&file.path)
            .display()
            .to_string();
        let delegate = described
            .iter()
            .map(|(label, caps)| {
                let how = caps.delegation.first().map_or_else(
                    || format!("delegate to \"{}\"", file.id),
                    |tool| {
                        format!(
                            "delegate with {} ({}: \"{}\")",
                            tool.tool, tool.agent_field, file.id
                        )
                    },
                );
                match label {
                    Some(label) => format!("{how} on {name} {label}"),
                    None => how,
                }
            })
            .collect::<Vec<_>>()
            .join(" or ");
        // Without a stored version, a restart is owed when any possible version needs it.
        let cold: Vec<&str> = described
            .iter()
            .filter(|(_, caps)| !caps.hot_reload)
            .map(|(label, _)| label.as_deref().unwrap_or_default())
            .collect();
        parts.push(match file.status {
            "edited" => format!(
                "{name}: {path} was edited by hand and was left as is (the user can overwrite it with `skillvolution agents add --force {}`); {delegate}",
                file.id
            ),
            "unchanged" => format!(
                "{name}: {} v{} already at {path} (unchanged); {delegate}",
                file.id, file.version
            ),
            status => {
                let restart = if cold.is_empty() {
                    "no restart needed".to_owned()
                } else if cold.len() == described.len() {
                    restart_needed = true;
                    format!("restart {name} to load it")
                } else {
                    restart_needed = true;
                    format!("restart {name} to load it if it is {}", cold.join(" or "))
                };
                format!(
                    "{name}: {status} {} v{} at {path}{}; {delegate}; {restart}",
                    file.id,
                    file.version,
                    file.model
                        .as_deref()
                        .map(|m| format!(" (model {m})"))
                        .unwrap_or_default()
                )
            }
        });
    }
    Ok(json!({
        "result": parts.join(" | "),
        "restart_needed": restart_needed,
        "notes": report.notes,
    }))
}

/// The enabled models of `tier` (every tier when `None`) for `client` (else the server's),
/// best first, each with how to pass it per delegation call on that client's version.
pub fn list_models(
    vault: &Vault,
    scope: &Scope,
    client: Option<ClientKind>,
    tier: Option<&str>,
) -> Result<Value> {
    let kind = client.or(scope.client).context(
        "this server was started without --client; pass `client` (claude-code or opencode)",
    )?;
    if Target::from_kind(kind).is_none() {
        return Ok(json!({
            "client": kind.token(),
            "models": [],
            "note": no_subagents(kind),
        }));
    }
    let target = target_of(kind)?;
    let described = described_caps(vault, kind)?;
    let version = vault.client_version(kind)?.map(|v| v.version);
    let stored = vault.client_models()?;
    let tiers: Vec<&str> = match tier {
        Some(tier) if !TIERS.contains(&tier) => bail!("tier must be one of {}", TIERS.join(", ")),
        Some(tier) => vec![tier],
        None => TIERS.to_vec(),
    };
    let mut models = Vec::new();
    for tier in tiers {
        for model in agents::tier_models(&stored, target, tier) {
            let per_call = described
                .iter()
                .map(|(label, caps)| {
                    let how = per_call(caps.per_call_model, caps.hot_reload, kind, &model);
                    match label {
                        Some(label) => format!("{} {label}: {how}", kind.display_name()),
                        None => how,
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            models.push(json!({
                "tier": tier,
                "model": model.model,
                "provider": model.provider.as_deref().unwrap_or("unknown"),
                "effort": model.effort,
                "priority": model.priority,
                "per_call": per_call,
            }));
        }
    }
    Ok(json!({
        "client": kind.token(),
        "version": version.map(|v| v.to_string()),
        "models": models,
    }))
}

/// How to use `model` for one delegation on a client whose calls take `format`.
fn per_call(
    format: ModelRefFormat,
    hot_reload: bool,
    kind: ClientKind,
    model: &TierModel,
) -> String {
    let reinstall = format!(
        "reinstall with install_agent (model: \"{}\"){}",
        model.model,
        if hot_reload {
            String::new()
        } else {
            format!(" and restart {}", kind.display_name())
        }
    );
    let pass = |value: &str| format!("pass model: \"{value}\" when delegating");
    match format {
        ModelRefFormat::None => format!(
            "not supported: {} at this version takes no model per call; {reinstall}",
            kind.display_name()
        ),
        ModelRefFormat::Alias if model.model.chars().all(|c| c.is_ascii_lowercase()) => {
            pass(&model.model)
        }
        ModelRefFormat::Alias => format!(
            "not passable per call ({} takes only an alias such as opus); {reinstall}",
            kind.display_name()
        ),
        ModelRefFormat::ProviderModel => match &model.provider {
            None => format!("not passable per call (unknown provider); {reinstall}"),
            Some(provider) => {
                let mut value = if model.model.contains('/') {
                    model.model.clone()
                } else {
                    format!("{provider}/{}", model.model)
                };
                if let Some(effort) = &model.effort {
                    value = format!("{value}#{effort}");
                }
                pass(&value)
            }
        },
    }
}
