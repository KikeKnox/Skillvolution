//! What a session start does about agents: refresh the stale managed agent files,
//! retire the project copies of promoted agents, promote heavily used global agents to a
//! per-user install (at most once a day), and the catalog block that lists the agents.
//! Nothing here runs a client's CLI or touches the network.

use crate::{
    agents::{self, AgentChange, InstallOptions, Refresh, Target},
    vault::{Candidate, Event, Vault},
};
use anyhow::{Error, Result};
use serde_json::json;
use std::{fmt::Write as _, path::Path};

/// Records the `agent_*` events of `changes` at `scope`, with the project only for a
/// project install.
fn log_changes(vault: &Vault, changes: &[AgentChange], scope: &str, project: Option<&str>) {
    let project = (scope == "project").then_some(project).flatten();
    agents::log_agent_events(vault, changes, scope, project);
}

/// Session-start agent upkeep, in order: retire the managed project copies of agents
/// promoted earlier (first, so a stale copy about to go is not rewritten; copies of an
/// agent promoted now are left until the next session there), rewrite outdated managed
/// files, then the daily promotion run. Never fails: each error goes to `report` and the
/// rest still runs. Returns the files rewritten, the retired built-in copies deleted and the
/// updates held for review.
pub fn upkeep(
    vault: &Vault,
    project: Option<&str>,
    project_dir: Option<&Path>,
    report: &mut dyn FnMut(Error),
) -> Refresh {
    if let Some(dir) = project_dir
        && let Err(error) = retire(vault, project, dir)
    {
        report(error);
    }
    let refreshed = match agents::refresh_outdated(vault, project, project_dir) {
        Ok(refreshed) => refreshed,
        Err(error) => {
            report(error);
            Refresh::default()
        }
    };
    for (change, scope) in refreshed.updated.iter().chain(&refreshed.retired) {
        log_changes(vault, std::slice::from_ref(change), scope, project);
    }
    match vault.claim_promotion_run() {
        Ok(true) => match vault.promotion_status() {
            Ok(status) => {
                promote(vault, &status.candidates, report);
            }
            Err(error) => report(error),
        },
        Ok(false) => {}
        Err(error) => report(error),
    }
    refreshed
}

/// Removes the managed project copies of promoted agents (see
/// `agents::retire_project_copies`), recording `agent_remove`.
fn retire(vault: &Vault, project: Option<&str>, project_dir: &Path) -> Result<()> {
    let promoted = vault.promoted_agents()?;
    if promoted.is_empty() {
        return Ok(());
    }
    let changes = agents::retire_project_copies(&promoted, project_dir)?;
    log_changes(vault, &changes, "project", project);
    Ok(())
}

/// Installs each of `candidates` in the per-user directory of every client set up per
/// user, through the same path as `agents add --global`, recording the `agent_*` events
/// and `agent_promote`, and marks it promoted. Project copies are left alone. A failed
/// install goes to `report` and the agent stays a candidate, as does one whose every
/// per-user copy is edited by hand (skipped, so nothing per user is ours). Returns the
/// agents promoted; none when no client with agents is set up per user.
pub fn promote(
    vault: &Vault,
    candidates: &[Candidate],
    report: &mut dyn FnMut(Error),
) -> Vec<String> {
    if candidates.is_empty() || agents::configured_targets(None).is_empty() {
        return Vec::new();
    }
    let mut promoted = Vec::new();
    for candidate in candidates {
        let ids = [candidate.id.clone()];
        let installed = match agents::install(vault, &ids, None, None, &InstallOptions::default()) {
            Ok(installed) => installed,
            Err(error) => {
                report(error.context(format!("promote agent {}", candidate.id)));
                continue;
            }
        };
        // Only a per-user copy that is ours (added, updated, overwritten or already
        // current) makes the agent promoted; retiring the project copies depends on it.
        let Some(version) = installed
            .files
            .iter()
            .find(|f| f.status != "edited")
            .map(|f| f.version)
        else {
            continue;
        };
        log_changes(vault, &installed.changes, "global", None);
        let clients: Vec<&str> = installed.files.iter().map(|f| f.target.token()).collect();
        vault.log_event(
            Event::new("agent_promote")
                .subject(&candidate.id, Some(version))
                .data(json!({
                    "projects": candidate.projects,
                    "active": candidate.active,
                    "delegations": candidate.delegations,
                    "clients": clients,
                })),
        );
        match vault.mark_promoted(&candidate.id) {
            Ok(()) => promoted.push(candidate.id.clone()),
            Err(error) => report(error),
        }
    }
    promoted
}

/// The upkeep notices for a session of `target`: one line naming `target`'s files that
/// `refreshed` rewrote and one per agent whose update it held for review. `None` when
/// there is nothing to say.
pub fn upkeep_notices(
    vault: &Vault,
    target: Target,
    refreshed: &Refresh,
) -> Result<Option<String>> {
    let mut text = String::new();
    // Only this client's files: the others are not this session's concern.
    let updated: Vec<String> = refreshed
        .updated
        .iter()
        .filter(|(change, _)| change.target == target)
        .map(|(change, scope)| {
            let level = if *scope == "project" {
                "local"
            } else {
                "global"
            };
            format!(
                "{} v{} ({level})",
                change.id,
                change.version.unwrap_or_default()
            )
        })
        .collect();
    if !updated.is_empty() {
        // A client without hot reload read its agent files before this hook ran.
        let restart = !vault.client_caps(target.kind())?.hot_reload;
        writeln!(
            text,
            "Agent files updated to the vault's current version: {}{}.",
            updated.join(", "),
            if restart {
                format!("; restart {} to load them", target.display_name())
            } else {
                String::new()
            }
        )?;
    }
    for (_, id, version) in refreshed
        .needs_review
        .iter()
        .filter(|(held, ..)| *held == target)
    {
        writeln!(
            text,
            "{id} v{version} available (needs review): run `skillvolution agents sync`"
        )?;
    }
    Ok((!text.is_empty()).then_some(text))
}
