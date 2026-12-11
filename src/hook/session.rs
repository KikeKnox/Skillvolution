use crate::{
    agent_session,
    agents::Target,
    clients::ClientKind,
    vault::{Event, Vault},
};
use anyhow::Result;
use serde_json::json;
use std::{fmt::Write as _, path::Path};

const CATALOG_LIMIT: i64 = 30;

pub fn session_start(vault: &Vault, project: Option<&str>) -> Result<String> {
    Ok(catalog(vault, project)?.0)
}

/// `session_start` for the `client` that emitted it, after the session-start agent
/// upkeep for `project_dir` (`agent_session::upkeep`), recording a `session_start` event
/// (the visible skills and whether the output was lean). A client that gets suggestions
/// with each prompt (`ClientKind::suggests_per_prompt`) gets the lean form (see
/// `lean_session_start`); the rest get the full skills catalog. An upkeep failure is
/// reported like a hook error and the context is still returned. A `subagent` session
/// (one a vault agent may be running in) gets no agent lines, which would invite it to
/// delegate, and no upkeep, which its parent session already ran.
pub fn session_start_recorded(
    vault: &Vault,
    project: Option<&str>,
    project_dir: Option<&Path>,
    client: ClientKind,
    subagent: bool,
) -> Result<String> {
    let mut report =
        |error: anyhow::Error| report_hook_error(vault, "session-start", client, &error);
    let refreshed = if subagent {
        crate::agents::Refresh::default()
    } else {
        agent_session::upkeep(vault, project, project_dir, &mut report)
    };
    let lean = client.suggests_per_prompt();
    let (text, visible) = if lean {
        let visible = vault.search("", project, 1, 0)?.total;
        let target = Target::from_kind(client).filter(|_| !subagent);
        let notices = match target {
            Some(target) => agent_session::upkeep_notices(vault, target, &refreshed)
                .unwrap_or_else(|error| {
                    report(error);
                    None
                }),
            None => None,
        };
        (
            lean_session_start(visible, target.is_some(), notices.as_deref()),
            visible,
        )
    } else {
        catalog(vault, project)?
    };
    vault.log_event(
        Event::new("session_start")
            .client(Some(client))
            .project(project)
            .data(json!({"catalog": visible, "lean": lean})),
    );
    Ok(text)
}

/// The lean session context: a pointer to the vault instead of its skills, which the
/// prompt hook suggests per request. Mentions `search_agents` when `delegates` (the
/// client has subagents and this is not a subagent session), then the agent upkeep
/// `notices`.
fn lean_session_start(visible: i64, delegates: bool, notices: Option<&str>) -> String {
    let skills = match visible {
        0 => "no published skills are visible to this project yet".to_owned(),
        1 => "1 published skill visible to this project".to_owned(),
        n => format!("{n} published skills visible to this project"),
    };
    let mut text = format!(
        "Skillvolution vault (shared procedural memory; {skills}). Before any non-trivial \
         task, follow step 1 of the `evolution` skill: skills matching each request are \
         suggested with it; otherwise run `search_skills`, writing `query` as that tool asks. Then \
         tell the user in one line which vault skill you are applying (id and version) or \
         that none matched. When you realize mid-task that you lack the know-how, follow \
         the `skill-acquisition` skill."
    );
    if delegates {
        text.push_str(
            " Before delegating work to a subagent, run `search_agents` and install a match \
             with `install_agent`.",
        );
    }
    text.push('\n');
    text.extend(notices);
    text
}

/// Reports a failure that must not fail the hook: on stderr and as a `hook_error` event
/// (hook and error class, never the message), like a hook that failed outright.
fn report_hook_error(vault: &Vault, hook: &str, client: ClientKind, error: &anyhow::Error) {
    eprintln!("skillvolution hook: {error:#}");
    vault.log_event(
        Event::new("hook_error")
            .client(Some(client))
            .data(json!({"hook": hook, "class": crate::vault::error_class(error)})),
    );
}

/// The session-start context and how many skills are visible to `project`.
fn catalog(vault: &Vault, project: Option<&str>) -> Result<(String, i64)> {
    let page = vault.search("", project, CATALOG_LIMIT, 0)?;
    let mut text = String::from(
        "Skillvolution vault (shared procedural memory). Before any non-trivial task, follow \
         step 1 of the `evolution` skill: check this catalog (run `search_skills` if nothing \
         here fits; matching skills are also suggested with each request), then tell the user \
         in one line which vault skill you are applying (id and version) or that none \
         matched. When you realize mid-task that you lack the know-how, follow the \
         `skill-acquisition` skill.\n",
    );
    if page.skills.is_empty() {
        text.push_str("No published skills are visible to this project yet.\n");
        return Ok((text, 0));
    }
    writeln!(text, "Published skills ({} visible):", page.total)?;
    for skill in &page.skills {
        write!(
            text,
            "- {} v{}: {}",
            skill.id, skill.version, skill.description
        )?;
        if skill.helped + skill.failed > 0 {
            write!(text, " [helped {}, failed {}]", skill.helped, skill.failed)?;
        }
        text.push('\n');
    }
    let shown = page.skills.len() as i64;
    if page.total > shown {
        writeln!(
            text,
            "- ...and {} more; use search_skills",
            page.total - shown
        )?;
    }
    Ok((text, page.total))
}
