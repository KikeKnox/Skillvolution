use crate::{
    clients::{ClientKind, HookSpec},
    vault::{Event, Vault},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
};

const REVIEW_TOOLS: [&str; 3] = ["publish_skill", "publish_agent", "report_skill_outcome"];
// Loading a skill is work too: whoever applied it owes an outcome report. Matched by
// suffix, like the review tools, since each client prefixes MCP tool names its own way.
const LOAD_TOOL: &str = "get_skill";
// Each client's file-editing tool names, from its `HookSpec` in the registry
// (`src/clients/`), which also holds its delegation tools.
pub const WORK_TOOLS: &[&str] = ClientKind::ClaudeCode.spec().hooks.work_tools;
pub const DEVIN_WORK_TOOLS: &[&str] = ClientKind::Devin.spec().hooks.work_tools;
pub const CODEX_WORK_TOOLS: &[&str] = ClientKind::Codex.spec().hooks.work_tools;
pub const GEMINI_WORK_TOOLS: &[&str] = ClientKind::Gemini.spec().hooks.work_tools;
pub const CURSOR_WORK_TOOLS: &[&str] = ClientKind::Cursor.spec().hooks.work_tools;

// Keep in sync with REVIEW_REMINDER in assets/opencode/skillvolution.js (a test in
// setup/plugin.rs checks it).
pub const STOP_REASON: &str = "Skillvolution review: you edited files, loaded vault skills, or delegated to vault agents since the last review. \
Follow the Report and Reflect steps of the evolution skill now: first call report_skill_outcome for every skill you loaded with get_skill and every vault agent you delegated to (not the built-in sv-high/sv-mid/sv-low) \
(helped, failed with the wrong step, or not_applicable); then, for any candidate lesson that meets every lesson criterion, \
dispatch a fresh subagent that follows the skill-evaluation skill now (agent-evaluation for an agent) \
— do not ask the user first — to judge it (global scope, project scope, or discard), then call publish_skill (publish_agent for an agent) with the verdict and its reason. \
If there is nothing to report or evaluate, say so in a single short line with no elaboration and no heading.";

pub fn stop(
    vault: &Vault,
    input: &str,
    project: Option<&str>,
    agent_dirs: &[std::path::PathBuf],
) -> Result<Option<Cow<'static, str>>> {
    let hooks = &ClientKind::ClaudeCode.spec().hooks;
    transcript_stop(vault, input, project, agent_dirs, hooks)
}

/// Returns a reason to block the stop when the transcript shows work not
/// followed by an outcome report or proposal, judged with the work and delegation
/// tools of `hooks` (the spec of the client that wrote the transcript). Each
/// transcript span is judged once, and a stop already continued by this hook is
/// never blocked.
pub fn transcript_stop(
    vault: &Vault,
    input: &str,
    project: Option<&str>,
    agent_dirs: &[std::path::PathBuf],
    hooks: &HookSpec,
) -> Result<Option<Cow<'static, str>>> {
    transcript_stop_as(vault, input, project, agent_dirs, hooks, None)
}

/// `transcript_stop`, recording `delegation` and `review_reminder` events for the
/// `client` that wrote the transcript (`None` records none, for callers without one).
pub fn transcript_stop_as(
    vault: &Vault,
    input: &str,
    project: Option<&str>,
    agent_dirs: &[std::path::PathBuf],
    hooks: &HookSpec,
    client: Option<ClientKind>,
) -> Result<Option<Cow<'static, str>>> {
    let input: Value = serde_json::from_str(input)?;
    let stop_hook_active = input["stop_hook_active"].as_bool() == Some(true);
    let (Some(session), Some(path)) = (
        input["session_id"].as_str(),
        input["transcript_path"].as_str(),
    ) else {
        return Ok(None);
    };
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut offset = vault.transcript_offset(session)?;
    if offset > file.metadata()?.len() {
        offset = 0;
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let complete = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    // Advance the offset even when this stop was itself caused by our own
    // block (stop_hook_active): otherwise the lines Claude wrote in response
    // (e.g. a report_skill_outcome call) get re-read on the next real stop,
    // mixed in with new unreviewed work, and mask it as already reviewed.
    vault.set_transcript_offset(session, offset + complete as u64)?;
    let scan = scan_span(&bytes[..complete], hooks);
    if client.is_some() {
        for (agent, model) in &scan.delegations {
            record_delegation(
                vault,
                project,
                client,
                Some(session),
                agent,
                model.as_deref(),
            );
        }
    }
    if stop_hook_active {
        // We reminded and the agent continued: the reminder was ignored unless the
        // span since shows a review.
        if client.is_some() && !scan.reviewed {
            log_reminder(vault, client, project, Some(session), "ignored");
        }
        return Ok(None);
    }
    let Some(delegated) = has_unreviewed_work(&bytes[..complete], hooks, |id| {
        if !matches!(vault.get(id, None, project), Ok(view) if view.kind == "agent") {
            return None;
        }
        crate::agents::managed_agent_version(agent_dirs, id)
    }) else {
        return Ok(None);
    };
    if client.is_some() {
        log_reminder(vault, client, project, Some(session), "fired");
    }
    Ok(Some(reason_with_delegations(&delegated)))
}

pub(super) fn log_reminder(
    vault: &Vault,
    client: Option<ClientKind>,
    project: Option<&str>,
    session: Option<&str>,
    state: &str,
) {
    vault.log_event(
        Event::new("review_reminder")
            .client(client)
            .project(project)
            .session(session)
            .data(json!({"state": state})),
    );
}

/// A `delegation` event: which agent, whether it is a built-in or a vault agent
/// (anything else is the client's own), its tier when it has one, and the model when
/// the tool call named it.
fn record_delegation(
    vault: &Vault,
    project: Option<&str>,
    client: Option<ClientKind>,
    session: Option<&str>,
    agent: &str,
    model: Option<&str>,
) {
    let (source, tier, version) = if let Some(builtin) = crate::agents::builtin(agent) {
        ("builtin", Some(builtin.meta.tier), None)
    } else {
        match vault.get(agent, None, project) {
            Ok(view) if view.kind == "agent" => {
                ("vault", view.meta.map(|meta| meta.tier), Some(view.version))
            }
            _ => ("other", None, None),
        }
    };
    vault.log_event(
        Event::new("delegation")
            .client(client)
            .project(project)
            .session(session)
            .subject(agent, version)
            .data(json!({"source": source, "level": tier, "model": model})),
    );
}

/// A delegation a client's plugin saw (the OpenCode plugin's `hook delegation`):
/// `{"agent": id, "model"?: model, "session"?: id}` in `input`, recorded as a
/// `delegation` event exactly like the ones the Claude Code Stop hook records.
pub fn plugin_delegation(
    vault: &Vault,
    project: Option<&str>,
    input: &str,
    client: ClientKind,
) -> Result<()> {
    let input: Value = serde_json::from_str(input)?;
    let agent = input["agent"]
        .as_str()
        .filter(|agent| !agent.is_empty())
        .ok_or_else(|| anyhow::anyhow!("delegation input needs an `agent` string"))?;
    record_delegation(
        vault,
        project,
        Some(client),
        input["session"].as_str(),
        agent,
        input["model"].as_str(),
    );
    Ok(())
}

/// A review reminder a client's plugin added (the OpenCode plugin's `hook reminder`):
/// `{"session"?: id}` in `input`, recorded as a `fired` `review_reminder` event.
pub fn plugin_reminder(
    vault: &Vault,
    project: Option<&str>,
    input: &str,
    client: ClientKind,
) -> Result<()> {
    let input: Value = serde_json::from_str(input)?;
    log_reminder(
        vault,
        Some(client),
        project,
        input["session"].as_str(),
        "fired",
    );
    Ok(())
}

/// What one transcript span shows, for telemetry.
struct SpanScan {
    /// Successful delegations (agent, model named in the call), in order.
    delegations: Vec<(String, Option<String>)>,
    /// Whether a review tool call succeeded in the span.
    reviewed: bool,
}

fn scan_span(span: &[u8], hooks: &HookSpec) -> SpanScan {
    // (tool_use id, delegation (agent, model) if it is one, whether it is a review)
    type Call = (String, Option<(String, Option<String>)>, bool);
    let mut calls: Vec<Call> = Vec::new();
    let mut failed = HashSet::new();
    for line in span.split(|b| *b == b'\n') {
        let Ok(entry) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        visit_objects(&entry, &mut |object| match object["type"].as_str() {
            Some("tool_use") => {
                let name = object["name"].as_str().unwrap_or_default();
                let id = object["id"].as_str().unwrap_or_default().to_owned();
                let delegation = hooks
                    .delegation_tools
                    .iter()
                    .find(|delegation| delegation.tool == name)
                    .and_then(|delegation| object["input"][delegation.agent_field].as_str())
                    .map(|agent| {
                        (
                            agent.to_owned(),
                            object["input"]["model"].as_str().map(str::to_owned),
                        )
                    });
                calls.push((id, delegation, is_review_tool(name)));
            }
            Some("tool_result") if object["is_error"].as_bool() == Some(true) => {
                if let Some(id) = object["tool_use_id"].as_str() {
                    failed.insert(id.to_owned());
                }
            }
            _ => {}
        });
    }
    let mut scan = SpanScan {
        delegations: Vec::new(),
        reviewed: false,
    };
    for (id, delegation, review) in calls {
        if failed.contains(&id) {
            continue;
        }
        scan.reviewed |= review;
        scan.delegations.extend(delegation);
    }
    scan
}

/// `STOP_REASON`, followed by a line naming the vault agents delegated to (so the
/// report is not misattributed to a built-in). The same format as the OpenCode plugin.
fn reason_with_delegations(delegated: &[(String, i64)]) -> Cow<'static, str> {
    if delegated.is_empty() {
        return Cow::Borrowed(STOP_REASON);
    }
    let names: Vec<String> = delegated
        .iter()
        .map(|(id, version)| format!("{id} v{version}"))
        .collect();
    Cow::Owned(format!(
        "{STOP_REASON}\nDelegated vault agents to report: {}.",
        names.join(", ")
    ))
}

/// Whether the transcript lines in `span` contain a work tool call after the
/// last review tool call. Work is a file edit (one of `hooks.work_tools`), a skill
/// load (`get_skill`) or a delegation (one of `hooks.delegation_tools`) to a vault
/// agent that has a generated file (`vault_agent_version`), whose outcome is owed.
/// A review or load whose tool_result is an error (a rejected publish, an unknown
/// skill id) did nothing, so it does not count.
///
/// `None` when nothing is owed; otherwise the vault agents (id, installed version, in
/// order of first delegation) delegated to since the last review.
fn has_unreviewed_work(
    span: &[u8],
    hooks: &HookSpec,
    vault_agent_version: impl Fn(&str) -> Option<i64>,
) -> Option<Vec<(String, i64)>> {
    let mut position = 0;
    let mut last_edit = None;
    let mut loads = Vec::new();
    let mut delegations: Vec<(usize, String, String, i64)> = Vec::new();
    let mut reviews = Vec::new();
    let mut failed = HashSet::new();
    for line in span.split(|b| *b == b'\n') {
        let Ok(entry) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        visit_objects(&entry, &mut |object| match object["type"].as_str() {
            Some("tool_use") => {
                position += 1;
                let name = object["name"].as_str().unwrap_or_default();
                let id = object["id"].as_str().unwrap_or_default();
                if hooks.work_tools.contains(&name) {
                    last_edit = Some(position);
                } else if is_load_tool(name) {
                    loads.push((position, id.to_owned()));
                } else if let Some((agent, version)) = hooks
                    .delegation_tools
                    .iter()
                    .find(|delegation| delegation.tool == name)
                    .and_then(|delegation| object["input"][delegation.agent_field].as_str())
                    .and_then(|agent| Some((agent, vault_agent_version(agent)?)))
                {
                    loads.push((position, id.to_owned()));
                    delegations.push((position, id.to_owned(), agent.to_owned(), version));
                } else if is_review_tool(name) {
                    reviews.push((position, id.to_owned()));
                }
            }
            Some("tool_result") if object["is_error"].as_bool() == Some(true) => {
                if let Some(id) = object["tool_use_id"].as_str() {
                    failed.insert(id.to_owned());
                }
            }
            _ => {}
        });
    }
    let last_success = |calls: Vec<(usize, String)>| {
        calls
            .into_iter()
            .filter(|(_, id)| !failed.contains(id))
            .map(|(position, _)| position)
            .max()
    };
    let last_work = last_edit.max(last_success(loads));
    let last_review = last_success(reviews);
    // None orders below any Some, so no work never blocks and work with no
    // successful review always does.
    if last_work <= last_review {
        return None;
    }
    let mut delegated: Vec<(String, i64)> = Vec::new();
    for (position, id, agent, version) in delegations {
        if failed.contains(&id)
            || last_review.is_some_and(|review| position < review)
            || delegated.iter().any(|(seen, _)| *seen == agent)
        {
            continue;
        }
        delegated.push((agent, version));
    }
    Some(delegated)
}

pub(super) fn is_review_tool(name: &str) -> bool {
    REVIEW_TOOLS.iter().any(|tool| name.ends_with(tool))
}

pub(super) fn is_load_tool(name: &str) -> bool {
    name.ends_with(LOAD_TOOL)
}

/// Calls `visit` on every object in the value, walking all of it rather than a
/// fixed path: transcript entry shapes vary across Claude Code versions, and
/// tool_use/tool_result blocks can be nested inside content arrays at
/// different depths. Array items are visited in order, so the blocks of one
/// content array keep their transcript order.
fn visit_objects(value: &Value, visit: &mut impl FnMut(&Value)) {
    match value {
        Value::Object(map) => {
            visit(value);
            map.values().for_each(|child| visit_objects(child, visit));
        }
        Value::Array(items) => items.iter().for_each(|child| visit_objects(child, visit)),
        _ => {}
    }
}
