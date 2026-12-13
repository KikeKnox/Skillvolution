use super::{
    reminder::{STOP_REASON, is_load_tool, is_review_tool, log_reminder},
    session::session_start,
};
use crate::{
    clients::{ClientKind, HookSpec},
    vault::Vault,
};
use anyhow::Result;
use serde_json::Value;

/// envelope Devin expects for injected context.
pub fn devin_session_start(vault: &Vault, project: Option<&str>) -> Result<String> {
    let context = session_start(vault, project)?;
    Ok(serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": context,
        }
    })
    .to_string())
}

/// The session a hook payload belongs to: `session_id`, or `conversation_id`
/// for clients that name it that way.
pub(super) fn session_of(input: &Value) -> Option<&str> {
    input["session_id"]
        .as_str()
        .or_else(|| input["conversation_id"].as_str())
}

/// Devin PostToolUse: `client_tool_use` with Devin's tools.
pub fn devin_tool_use(vault: &Vault, input: &str) -> Result<()> {
    client_tool_use(vault, input, &ClientKind::Devin.spec().hooks)
}

/// PostToolUse for a flag-tracked client: `tool_use` with its edit tools, where a call
/// to one of its shell tools whose command writes files (`HookSpec::is_work`) is work
/// too.
pub fn client_tool_use(vault: &Vault, input: &str, hooks: &HookSpec) -> Result<()> {
    track_tool(vault, input, |tool, tool_input| {
        hooks.is_work(tool, tool_input)
    })
}

/// PostToolUse for the flag-tracked clients (every client but Claude Code, whose
/// transcript is scanned instead): flags the session as having done work (which a
/// previous review no longer covers) when the tool is one of `work_tools` or the
/// vault's `get_skill`, or as having reviewed it after a review tool. Any other tool
/// leaves the flags alone. The flags live in `devin_hook_state`, whatever the client.
pub fn tool_use(vault: &Vault, input: &str, work_tools: &[&str]) -> Result<()> {
    track_tool(vault, input, |tool, _| work_tools.contains(&tool))
}

/// The flag update for one finished tool call, with `is_work` judging the tool and its
/// `tool_input`.
fn track_tool(vault: &Vault, input: &str, is_work: impl Fn(&str, &Value) -> bool) -> Result<()> {
    let input: Value = serde_json::from_str(input)?;
    let (Some(session), Some(tool)) = (session_of(&input), input["tool_name"].as_str()) else {
        return Ok(());
    };
    if is_review_tool(tool) {
        vault.mark_devin_review(session)
    } else if is_work(tool, &input["tool_input"]) || is_load_tool(tool) {
        vault.mark_devin_work(session)
    } else {
        Ok(())
    }
}

/// Devin Stop: returns the review reason when the span since the last stop
/// has work not followed by a review. Every judged stop consumes its span, so
/// a stop caused by the agent simply ignoring the reminder is not blocked
/// again. A stop already continued by this hook (stop_hook_active) is never
/// blocked and leaves the flags alone.
/// The same judgment serves every flag-tracked client.
pub fn devin_stop(vault: &Vault, input: &str) -> Result<Option<&'static str>> {
    devin_stop_as(vault, input, None, None)
}

/// `devin_stop`, recording `review_reminder` events for the `client` (`None` records
/// none).
pub fn devin_stop_as(
    vault: &Vault,
    input: &str,
    project: Option<&str>,
    client: Option<ClientKind>,
) -> Result<Option<&'static str>> {
    let input: Value = serde_json::from_str(input)?;
    let session = session_of(&input);
    if input["stop_hook_active"].as_bool() == Some(true) {
        // We reminded and the agent continued: ignored unless it reviewed since.
        if let (Some(session), Some(_)) = (session, client)
            && !vault.peek_devin_hook_state(session)?.1
        {
            log_reminder(vault, client, project, Some(session), "ignored");
        }
        return Ok(None);
    }
    let Some(session) = session else {
        return Ok(None);
    };
    let (worked, reviewed) = vault.take_devin_hook_state(session)?;
    let reminder = (worked && !reviewed).then_some(STOP_REASON);
    if reminder.is_some() && client.is_some() {
        log_reminder(vault, client, project, Some(session), "fired");
    }
    Ok(reminder)
}

/// Devin SessionEnd: drops the session's flag row so the table does not grow
/// with dead sessions.
pub fn devin_session_end(vault: &Vault, input: &str) -> Result<()> {
    let input: Value = serde_json::from_str(input)?;
    if let Some(session) = session_of(&input) {
        vault.clear_devin_hook_state(session)?;
    }
    Ok(())
}

/// Devin tool names the evolution workflow needs without prompting: subagent
/// dispatch (not covered by the documented `permissions` tool list, which only
/// names read/edit/grep/glob/exec) is handled here via PermissionRequest.
const DEVIN_AUTO_APPROVE_TOOLS: [&str; 2] = ["run_subagent", "read_subagent"];

/// Devin PermissionRequest: approves the subagent and vault MCP tools the
/// evolution flow requires; any other tool prints nothing so the normal
/// permission prompt still runs.
pub fn devin_approve(input: &str) -> Result<Option<&'static str>> {
    let input: Value = serde_json::from_str(input)?;
    let Some(tool) = input["tool_name"].as_str() else {
        return Ok(None);
    };
    let approved =
        DEVIN_AUTO_APPROVE_TOOLS.contains(&tool) || tool.starts_with("mcp__skillvolution__");
    Ok(approved.then_some("Skillvolution-managed tool"))
}
