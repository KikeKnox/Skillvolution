use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Read, Write},
    path::PathBuf,
};

use crate::clients::ClientKind;
use crate::mcp_agents;
use crate::vault::{
    AgentMeta, DEFAULT_SINCE, Event, MAX_REASON_CHARS, Proposal, Vault, error_class, scrub_text,
    search_query_for_event,
};

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const SERVER_NAME: &str = "skillvolution";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// A request line larger than this is refused outright rather than buffered
/// in full; 4 MiB comfortably covers the largest legitimate tool call
/// (`content` alone is capped at 65,536 bytes) with headroom to spare.
const MAX_LINE_BYTES: u64 = 4 * 1024 * 1024;
/// Matches `validate_id` in `vault/mod.rs`: lowercase letters and digits,
/// separated by single hyphens. Applies to skill ids and, separately, to each
/// tag (tags additionally cap at 32 bytes and 8 items — see `validate_tags`).
const ID_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

pub(crate) fn tools() -> Value {
    json!([
        {
            "name": "search_skills",
            "description": "Search the shared skill vault before starting a non-trivial task, and again whenever you hit something you don't know how to do (matching skills may also be suggested with each request). Matches words in skill ids, descriptions, tags, and bodies, ranked by relevance and by reported outcomes: a skill with more failed than helped reports on its current version (plus half the record of its previous version) is demoted, so it can land below a weaker text match, while a proven one is promoted. Returns `skills` (metadata only: id, version, description, tags, and the current version's helped/failed/not_applicable counts — call get_skill for the body), `total`, and `has_more` for pagination. An empty query lists the catalog. Write queries as English keywords (technology, action, symptom) even when the request is in another language; if nothing fits, retry with a reformulation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "maxLength": 512, "description": "English keywords (technology, action, symptom), even for non-English requests, e.g. 'cargo flaky test timeout'"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
                    "offset": {"type": "integer", "minimum": 0, "default": 0}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "get_skill",
            "description": "Load the body of one published skill that matched your task, then tell the user in one line which skill (id and version) you are applying. Defaults to the latest published version. Only returns skills visible to the current project (global skills, plus this project's own); a deprecated skill still returns its body, with a `deprecated: true` flag. Loading a skill commits you to reporting it: after applying it, call report_skill_outcome with this id and version, as the result's `next` field says. Refuses vault agents: find them with search_agents, install with install_agent and delegate to them instead; an agent's prompt is never loaded into your context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "version": {"type": "integer", "minimum": 1}
                },
                "required": ["id"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "report_skill_outcome",
            "description": "After applying a skill loaded with get_skill, record whether it helped. Failures with a concrete note are the most valuable signal for improving skills. Also takes a vault agent id and version (from search_agents or install_agent), after delegating to that agent; not the built-in sv-high, sv-mid and sv-low, which have no vault row.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "version": {"type": "integer", "minimum": 1},
                    "result": {"type": "string", "enum": ["helped", "failed", "not_applicable"]},
                    "note": {"type": "string", "maxLength": 2048, "description": "What happened when the skill was applied; for failures, which step was wrong and why"}
                },
                "required": ["id", "version", "result", "note"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true}
        },
        {
            "name": "publish_skill",
            "description": "Publish a new skill or a complete replacement of an existing one, visible to agents immediately. Publish only lessons that a fresh-context evaluation judged worth keeping: verified, reusable, non-obvious. `scope` is fixed on an id's first publish and can't change on later revisions. `content` must contain the headings `## When to use`, `## Procedure`, `## Pitfalls`, and `## Verification`, in that order (extra `##` sections are fine). `description`, `content`, and `evidence` are scanned for credential-shaped values and the publish is refused if one is found. `verdict` must be exactly \"keep global\" or \"keep project\" (compared case-insensitively after trimming) and must agree with `scope`. Agents are published with publish_agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "Stable lowercase-hyphenated id, e.g. 'rust-sqlite-busy-timeout'"},
                    "description": {"type": "string", "maxLength": 280, "description": "One line starting with 'Use when', naming the situation that should trigger the skill"},
                    "tags": {"type": "array", "items": {"type": "string", "maxLength": 32, "pattern": ID_PATTERN}, "maxItems": 8},
                    "content": {"type": "string", "maxLength": 65536, "description": "Full markdown body with sections: When to use, Procedure, Pitfalls, Verification"},
                    "evidence": {"type": "string", "maxLength": 16384, "description": "Observed / Tried / Result: what actually happened in this session"},
                    "expected_version": {"type": "integer", "minimum": 0, "description": "Current published version of the skill, or 0 for a new skill"},
                    "scope": {"type": "string", "enum": ["global", "project"], "default": "global", "description": "project when the lesson only applies to this repository"},
                    "verdict": {"type": "string", "enum": ["keep global", "keep project"], "description": "The fresh-context evaluator's verdict line, verbatim. A discard verdict must never be published."},
                    "verdict_reason": {"type": "string", "maxLength": 280, "description": "The evaluator's one-line reason for that verdict, verbatim"},
                    "replaces_proven": {"type": "boolean", "default": false, "description": "Set true only when replacing a version with more helped than failed reports, after merging its content rather than rewriting it"}
                },
                "required": ["id", "description", "content", "evidence", "expected_version", "verdict", "verdict_reason"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false}
        },
        {
            "name": "usage_report",
            "description": "Read-only summary of local Skillvolution usage telemetry over all projects (not just this one), for when the user asks how Skillvolution is performing or after repeated failures. Returns `since`, `events`, `searches`/`searches_empty`, `searches_without_results` (top queries that found nothing), `loaded_without_report` (skills loaded with get_skill and never reported, per id and version), `usage` (sessions, loads and delegations by client, delegations by agent and model) and `errors` (mcp_error/hook_error by tool or hook and class). Counts only: never prompt text. `since` is YYYY-MM-DD or a number of days like 30d (default 30d); detailed events are kept 180 days. With `history: true` it returns lifetime totals instead, from permanent totals (`first_at`, `last_at`, `events`, `projects`, `events_by_kind`, `sessions_by_client`, `searches`/`searches_empty`, `loads_by_skill`, `delegations_by_agent`, `delegations_by_model`, `errors`); with `id` (a skill or agent id) that entry's lifetime history (`kind`, `created_at`, `versions` with uses per version, `first_used`, `last_used`, `uses`, `projects`, `counts` by event kind, `uses_by_client`, `outcomes`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": {"type": "string", "maxLength": 16, "default": "30d", "description": "Window start: YYYY-MM-DD or a number of days such as 7d"},
                    "history": {"type": "boolean", "default": false, "description": "Lifetime totals over every project instead of the window"},
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "A skill or agent id: its lifetime history instead of the window"}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "search_agents",
            "description": "Search the vault's subagents (and the built-in tier agents sv-high, sv-mid, sv-low) visible from this project, before delegating work to a subagent. Matches words in agent ids, descriptions and tiers; an empty query lists them all. Returns `agents` (metadata only, never the prompt: id, version, tier, description, `installed` (local, global, both, or no) and `outdated` (an installed copy is an older version)), `total`, and `has_more`. Install one with install_agent, delegate to it by the name install_agent returns, then call report_skill_outcome with its id and version.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "maxLength": 512, "description": "English keywords for the work to delegate, e.g. 'review diff'"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
                    "offset": {"type": "integer", "minimum": 0, "default": 0}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "install_agent",
            "description": "Install a vault agent as a subagent file in this project for the client running this server (for every configured client when the server does not know its client), exactly as `skillvolution agents add` does; the file is kept out of git through .git/info/exclude. Files edited by hand or not generated by Skillvolution are never overwritten. Optionally pins `model`, which must be one of list_models' models for the agent's tier. Returns `result`, one line per client with the path, version, how to delegate to it, and whether the client needs a restart to see it (`restart_needed`), plus `notes`. Never returns the agent's prompt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "model": {"type": "string", "maxLength": 128, "description": "A model from list_models for the agent's tier; omit for the tier's preferred one"}
                },
                "required": ["id"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true}
        },
        {
            "name": "list_models",
            "description": "List the enabled models of a tier (high, mid, low; all tiers when omitted) for the client running this server, best first, to pick one when delegating. Each has `model`, `provider` (unknown when not configured), `effort`, `priority` (null for the compiled default) and `per_call`: how to pass it in the delegation call, or why the client cannot take a model per call (then reinstall the agent with install_agent and that model). `client` is required when the server was started without --client.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tier": {"type": "string", "enum": ["high", "mid", "low"]},
                    "client": {"type": "string", "enum": ["claude-code", "opencode"]}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "publish_agent",
            "description": "Publish a new vault agent (a subagent with a bounded role, a tier and an output contract) or a complete replacement of one, visible to search_agents immediately. Publish only an agent that a fresh-context evaluator following the agent-evaluation skill judged worth keeping. `content` is the agent's prompt: it must contain `## Output contract`, and may have `## Role`, `## Procedure` and `## Limits`, in the order Role, Procedure, Output contract, Limits. `tools` is required and must not be empty: declare only what the agent needs; a published agent is never allowed to delegate to other subagents. Every id in `skills` must be a published skill visible from the agent's scope, and needs `mcp` in `tools`. `scope` is fixed on an id's first publish. `description`, `content`, and `evidence` are scanned for credential-shaped values. `verdict` must be exactly \"keep global\" or \"keep project\" and must agree with `scope`. Returns the id and version, never the prompt; install it with install_agent to delegate to it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "Stable lowercase-hyphenated id, e.g. 'changelog-writer'; not sv-* nor a client built-in agent name"},
                    "description": {"type": "string", "maxLength": 280, "description": "One line starting with 'Use when', naming the work an orchestrator should delegate to it"},
                    "tags": {"type": "array", "items": {"type": "string", "maxLength": 32, "pattern": ID_PATTERN}, "maxItems": 8},
                    "tier": {"type": "string", "enum": ["high", "mid", "low"], "description": "Model tier the work needs: low for search, summaries and mechanical edits; mid for bounded implementation and review; high for design and hard debugging"},
                    "effort": {"type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Only to override the tier's effort"},
                    "tools": {"type": "array", "items": {"type": "string", "enum": ["read", "edit", "shell", "web", "mcp"]}, "minItems": 1, "uniqueItems": true, "description": "The tools the agent may use (read is always allowed); the generated subagent file also denies delegating to other subagents"},
                    "skills": {"type": "array", "items": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN}, "maxItems": 8, "description": "Vault skills the agent loads with get_skill before starting"},
                    "content": {"type": "string", "maxLength": 65536, "description": "The agent's prompt: ## Role, ## Procedure, ## Output contract (required), ## Limits"},
                    "evidence": {"type": "string", "maxLength": 16384, "description": "Observed / Tried / Result: the delegations that show the agent works"},
                    "expected_version": {"type": "integer", "minimum": 0, "description": "Current published version of the agent, or 0 for a new agent"},
                    "scope": {"type": "string", "enum": ["global", "project"], "default": "global", "description": "project when the agent only applies to this repository"},
                    "verdict": {"type": "string", "enum": ["keep global", "keep project"], "description": "The fresh-context evaluator's verdict line, verbatim. A discard verdict must never be published."},
                    "verdict_reason": {"type": "string", "maxLength": 280, "description": "The evaluator's one-line reason for that verdict, verbatim"},
                    "replaces_proven": {"type": "boolean", "default": false, "description": "Set true only when replacing a version with more helped than failed reports, after merging its content rather than rewriting it"}
                },
                "required": ["id", "description", "tier", "tools", "content", "evidence", "expected_version", "verdict", "verdict_reason"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false}
        }
    ])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[serde(default)]
    query: String,
    #[serde(default = "default_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

fn default_limit() -> i64 {
    20
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallArgs {
    id: String,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelsArgs {
    tier: Option<String>,
    client: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageArgs {
    since: Option<String>,
    #[serde(default)]
    history: bool,
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetArgs {
    id: String,
    version: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutcomeArgs {
    id: String,
    version: i64,
    result: String,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishArgs {
    id: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    content: String,
    evidence: String,
    expected_version: i64,
    #[serde(default)]
    scope: Option<String>,
    verdict: String,
    verdict_reason: String,
    #[serde(default)]
    replaces_proven: bool,
}

/// `publish_agent`'s arguments: `publish_skill`'s plus the agent's metadata.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishAgentArgs {
    id: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    tier: String,
    effort: Option<String>,
    tools: Option<Vec<String>>,
    #[serde(default)]
    skills: Vec<String>,
    content: String,
    evidence: String,
    expected_version: i64,
    #[serde(default)]
    scope: Option<String>,
    verdict: String,
    verdict_reason: String,
    #[serde(default)]
    replaces_proven: bool,
}

impl PublishAgentArgs {
    /// The publication fields and the agent's metadata (always a subagent).
    fn split(self) -> (PublishArgs, AgentMeta) {
        let meta = AgentMeta {
            role: "subagent".to_owned(),
            tier: self.tier,
            effort: self.effort,
            tools: self.tools,
            skills: self.skills,
        };
        let args = PublishArgs {
            id: self.id,
            description: self.description,
            tags: self.tags,
            content: self.content,
            evidence: self.evidence,
            expected_version: self.expected_version,
            scope: self.scope,
            verdict: self.verdict,
            verdict_reason: self.verdict_reason,
            replaces_proven: self.replaces_proven,
        };
        (args, meta)
    }
}

/// Where the server runs, from `serve`'s flags and environment.
pub struct ServerContext {
    /// Project key for project-scoped skills, agents, outcomes and events.
    pub project: Option<String>,
    /// The directory `install_agent` writes project agent files in.
    pub project_dir: PathBuf,
    /// The client that started the server (`--client`), if setup passed it.
    pub client: Option<ClientKind>,
}

struct Server {
    vault: Vault,
    project: Option<String>,
    project_dir: PathBuf,
    client: Option<ClientKind>,
}

pub fn serve(vault: Vault, context: ServerContext) -> Result<()> {
    let mut server = Server {
        vault,
        project: context.project,
        project_dir: context.project_dir,
        client: context.client,
    };
    let mut output = std::io::stdout().lock();
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut line)
            .context("reading MCP request line")?;
        if read == 0 {
            return Ok(());
        }
        if line.len() as u64 >= MAX_LINE_BYTES && !line.ends_with(b"\n") {
            // The rest of this oversized line is still sitting unread on
            // stdin; drain it so the next `read_until` starts clean on the
            // following line instead of parsing its tail as a new request.
            drain_until_newline(&mut input)?;
            write_message(
                &mut output,
                &error_message(
                    Value::Null,
                    -32600,
                    &format!("request line exceeds {MAX_LINE_BYTES} bytes"),
                ),
            )?;
            continue;
        }
        let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        if trimmed.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        // A single malformed line (invalid UTF-8, or valid UTF-8 that isn't
        // JSON) must not take the whole server down: reply with a parse
        // error and keep reading.
        let text = match std::str::from_utf8(trimmed) {
            Ok(text) => text,
            Err(error) => {
                write_message(
                    &mut output,
                    &error_message(Value::Null, -32700, &format!("parse error: {error}")),
                )?;
                continue;
            }
        };
        let request: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                write_message(
                    &mut output,
                    &error_message(Value::Null, -32700, &format!("parse error: {error}")),
                )?;
                continue;
            }
        };
        if request.is_array() {
            write_message(
                &mut output,
                &error_message(Value::Null, -32600, "batch requests are not supported"),
            )?;
            continue;
        }
        // A JSON-RPC id must be a string, number, or null; an id we can't
        // trust the shape of gets `null` back rather than being echoed.
        let jsonrpc_valid = request.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
        let id_shape_valid = !matches!(
            request.get("id"),
            Some(Value::Object(_)) | Some(Value::Array(_))
        );
        if !jsonrpc_valid || !id_shape_valid {
            // JSON-RPC forbids replying to a notification (an object with no
            // `id` member), even with an error.
            if request.as_object().is_some_and(|o| !o.contains_key("id")) {
                eprintln!("skillvolution: ignoring invalid notification: {text}");
                continue;
            }
            write_message(
                &mut output,
                &error_message(
                    Value::Null,
                    -32600,
                    "request must have \"jsonrpc\": \"2.0\" and an id that is a string, number, or null",
                ),
            )?;
            continue;
        }
        let method = request.get("method").and_then(Value::as_str);
        let is_response =
            method.is_none() && (request.get("result").is_some() || request.get("error").is_some());
        if is_response {
            continue;
        }
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let Some(method) = method else {
            write_message(&mut output, &error_message(id, -32600, "missing method"))?;
            continue;
        };
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let reply = match server.dispatch(method, params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => error_message(id, code, &message),
        };
        write_message(&mut output, &reply)?;
    }
}

/// Discards input up to and including the next newline, in bounded chunks, so
/// the tail of a line rejected as oversized isn't parsed as the start of the
/// next request.
fn drain_until_newline(input: &mut impl BufRead) -> Result<()> {
    let mut junk = Vec::new();
    loop {
        junk.clear();
        let read = (&mut *input)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut junk)
            .context("draining oversized MCP request line")?;
        if read == 0 || junk.ends_with(b"\n") {
            return Ok(());
        }
    }
}

/// A tool call can fail two different ways: a malformed request the client
/// sent (unknown tool, missing `name`) is a JSON-RPC protocol error, while a
/// failure the tool itself raised (bad argument values, a vault error) is
/// reported as an `isError` tool result so the model can see and react to it.
enum ToolCallError {
    InvalidParams(String),
    ToolFailure(anyhow::Error),
}

impl From<anyhow::Error> for ToolCallError {
    fn from(error: anyhow::Error) -> Self {
        ToolCallError::ToolFailure(error)
    }
}

impl From<serde_json::Error> for ToolCallError {
    fn from(error: serde_json::Error) -> Self {
        ToolCallError::ToolFailure(error.into())
    }
}

impl Server {
    /// Records a usage event for this server. The one place that decides which client
    /// the events belong to: the one `--client` named (with its stored version), or none
    /// for a server started without it.
    fn log(&self, event: Event<'_>) {
        self.vault
            .log_event(event.client(self.client).project(self.project.as_deref()));
    }

    fn agent_scope(&self) -> mcp_agents::Scope<'_> {
        mcp_agents::Scope {
            project: self.project.as_deref(),
            project_dir: &self.project_dir,
            client: self.client,
        }
    }

    fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, (i32, String)> {
        match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => match self.call_logged(params) {
                Ok(value) => Ok(json!({
                    "content": [{"type": "text", "text": value.to_string()}],
                    "isError": false,
                })),
                Err(ToolCallError::InvalidParams(message)) => Err((-32602, message)),
                Err(ToolCallError::ToolFailure(error)) => Ok(json!({
                    "content": [{"type": "text", "text": format!("{error:#}")}],
                    "isError": true,
                })),
            },
            _ => Err((-32601, format!("method not found: {method}"))),
        }
    }

    /// `call`, recording a `mcp_error` event (tool and error class, never the message)
    /// when the tool fails. A refused publish is a `publish_rejected` event instead:
    /// it is the vault doing its job, not a malfunction.
    fn call_logged(&mut self, params: Value) -> Result<Value, ToolCallError> {
        let tool = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let result = self.call(params);
        if let (Err(ToolCallError::ToolFailure(error)), Some(tool)) = (&result, &tool)
            && tool != "publish_skill"
            && tool != "publish_agent"
        {
            self.log(
                Event::new("mcp_error").data(json!({"tool": tool, "class": error_class(error)})),
            );
        }
        result
    }

    fn call(&mut self, params: Value) -> Result<Value, ToolCallError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolCallError::InvalidParams("missing tool name".to_string()))?;
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(arguments) => arguments.clone(),
        };
        let project = self.project.as_deref();
        let parse_error = |error| anyhow::anyhow!("invalid arguments for {name}: {error}");
        match name {
            "search_skills" => {
                let args: SearchArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                let page = self
                    .vault
                    .search(&args.query, project, args.limit, args.offset)?;
                self.log(Event::new("search").data(json!({
                    "query": search_query_for_event(&args.query),
                    "total": page.total,
                    "ids": page.skills.iter().map(|skill| skill.id.as_str()).collect::<Vec<_>>(),
                })));
                Ok(serde_json::to_value(page)?)
            }
            "get_skill" => {
                let args: GetArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                let skill = self.vault.get(&args.id, args.version, project)?;
                if skill.kind == "agent" {
                    return Err(anyhow::anyhow!(
                        "{} is an agent, not a skill; delegate to it as a subagent instead \
                         (the user installs it with `skillvolution agents add {}`). From this \
                         session, install it with install_agent and delegate by the name it returns.",
                        skill.id,
                        skill.id
                    )
                    .into());
                }
                // Best effort: load telemetry must never fail the load itself.
                if let Err(error) = self.vault.record_load(&skill.id, skill.version, project) {
                    eprintln!(
                        "skillvolution: could not record load of {} v{}: {error:#}",
                        skill.id, skill.version
                    );
                }
                self.log(Event::new("load").subject(&skill.id, Some(skill.version)));
                let next = format!(
                    "Apply this procedure only as far as it fits the task, verify the result with its \
                     Verification section, then call report_skill_outcome with id {} and version {}: \
                     helped, failed (name the step that was wrong), or not_applicable.",
                    skill.id, skill.version
                );
                let mut value = serde_json::to_value(skill)?;
                value["next"] = json!(next);
                Ok(value)
            }
            "report_skill_outcome" => {
                let args: OutcomeArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                self.vault.record_outcome(
                    &args.id,
                    args.version,
                    &args.result,
                    &args.note,
                    project,
                )?;
                self.log(
                    Event::new("outcome")
                        .subject(&args.id, Some(args.version))
                        .data(json!({"result": args.result})),
                );
                Ok(json!({"recorded": true}))
            }
            "search_agents" => {
                let args: SearchArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                Ok(mcp_agents::search(
                    &self.vault,
                    &self.agent_scope(),
                    &args.query,
                    args.limit,
                    args.offset,
                )?)
            }
            "install_agent" => {
                let args: InstallArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                Ok(mcp_agents::install(
                    &self.vault,
                    &self.agent_scope(),
                    &args.id,
                    args.model.as_deref(),
                )?)
            }
            "list_models" => {
                let args: ModelsArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                let client = match args.client.as_deref() {
                    None => None,
                    Some(token) => Some(
                        ClientKind::with_agents()
                            .find(|kind| kind.token() == token)
                            .with_context(|| format!("unknown client {token}"))?,
                    ),
                };
                Ok(mcp_agents::list_models(
                    &self.vault,
                    &self.agent_scope(),
                    client,
                    args.tier.as_deref(),
                )?)
            }
            "usage_report" => {
                let args: UsageArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                if let Some(id) = &args.id {
                    return Ok(serde_json::to_value(self.vault.subject_history(id)?)?);
                }
                if args.history {
                    return Ok(serde_json::to_value(self.vault.usage_history()?)?);
                }
                let since = args.since.as_deref().unwrap_or(DEFAULT_SINCE);
                Ok(serde_json::to_value(self.vault.usage_report(since)?)?)
            }
            "publish_skill" => {
                let args: PublishArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                Ok(self.publish(&args, None)?)
            }
            "publish_agent" => {
                let args: PublishAgentArgs =
                    serde_json::from_value(arguments).map_err(parse_error)?;
                let (args, meta) = args.split();
                Ok(self.publish(&args, Some(&meta))?)
            }
            other => Err(ToolCallError::InvalidParams(format!(
                "unknown tool: {other}"
            ))),
        }
    }

    /// `publish_skill` (no `meta`) or `publish_agent`: publishes the evaluated entry and
    /// records a `publish` event, or a `publish_rejected` one with the scrubbed reason.
    fn publish(&mut self, args: &PublishArgs, meta: Option<&AgentMeta>) -> Result<Value> {
        let published = self.try_publish(args, meta);
        let agent = meta.is_some();
        match &published {
            Ok(revision) => self.log(
                Event::new("publish")
                    .subject(&revision.id, Some(revision.version))
                    .data(json!({
                        "scope": if revision.scope.is_some() { "project" } else { "global" },
                        "update": args.expected_version > 0,
                        "agent": agent,
                    })),
            ),
            Err(error) => self.log(Event::new("publish_rejected").subject(&args.id, None).data(
                json!({
                    "reason": scrub_text(&format!("{error:#}"), MAX_REASON_CHARS),
                    "agent": agent,
                }),
            )),
        }
        let revision = published?;
        let next = if agent {
            "Published and immediately visible to search_agents. Tell the user the agent id and version; install it with install_agent to delegate to it. The user can hide it later with `skillvolution deprecate ID`."
        } else {
            "Published and immediately visible to agents. Tell the user the skill id and version; they can hide it later with `skillvolution deprecate ID`."
        };
        Ok(json!({
            "id": revision.id,
            "version": revision.version,
            "status": revision.status,
            "expected_version": revision.expected_version,
            "scope": revision.scope,
            "next": next,
        }))
    }

    /// Resolves the scope and proposes the entry; every refusal is an error for `publish`.
    fn try_publish(
        &mut self,
        args: &PublishArgs,
        meta: Option<&AgentMeta>,
    ) -> Result<crate::vault::Revision> {
        let project = self.project.as_deref();
        let scope = match args.scope.as_deref() {
            None | Some("global") => None,
            Some("project") => Some(project.context(
                "this server has no project key: it was not started inside a git \
                 repository (or with --project); use scope global instead",
            )?),
            Some(other) => anyhow::bail!("scope must be global or project, not {other:?}"),
        };
        // An agent published over MCP must declare its tools, so a model cannot publish an
        // agent with every tool. (Generated files always deny delegation regardless.)
        // The user's own `skillvolution publish` of an AGENT.md may still omit them.
        if meta.is_some_and(|meta| meta.tools.as_ref().is_none_or(Vec::is_empty)) {
            anyhow::bail!(
                "tools: declare the tools the agent needs (at least read; any of {}); \
                 an agent published with publish_agent must never delegate to other subagents",
                crate::vault::TOOLS.join(", ")
            );
        }
        if meta.is_none() && self.vault.kind(&args.id)?.as_deref() == Some("agent") {
            anyhow::bail!(
                "{}; publish agents with publish_agent",
                crate::vault::kind_conflict(&args.id, "agent")
            );
        }
        let proposal = Proposal {
            id: &args.id,
            description: &args.description,
            tags: &args.tags,
            content: &args.content,
            evidence: &args.evidence,
            expected_version: args.expected_version,
            scope,
            verdict: &args.verdict,
            verdict_reason: &args.verdict_reason,
            replaces_proven: args.replaces_proven,
        };
        match meta {
            Some(meta) => self.vault.propose_agent(&proposal, meta),
            None => self.vault.propose(&proposal),
        }
    }
}

fn initialize(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS
        .into_iter()
        .find(|supported| Some(*supported) == requested)
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
        "capabilities": {"tools": {"listChanged": false}},
        "instructions": "Call search_skills before starting non-trivial work (matching skills may also be suggested with each request), \
            and get_skill to load a match's body; tell the user in one line which skill (id and version) you are applying. \
            Every skill loaded with get_skill needs a report: after applying it, call report_skill_outcome so future rankings reflect what happened. \
            When you hit something you don't know how to do, follow the skill-acquisition skill: search the vault first, then research and verify. \
            Only call publish_skill after a fresh subagent following the skill-evaluation skill has judged the lesson worth keeping. \
            Before delegating work to a subagent, call search_agents; install a match with install_agent and delegate to it by the name it returns, \
            passing a model from list_models where the client takes one per call; never load an agent's prompt (get_skill refuses agents). \
            After the delegation, call report_skill_outcome with the agent's id and version. \
            Only call publish_agent after a fresh subagent following the agent-evaluation skill has judged the agent worth keeping. \
            Call usage_report when the user asks how Skillvolution is performing, or after repeated failures."
    })
}

fn error_message(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn write_message(output: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `enum` of `property` in the input schema of `tool`.
    fn schema_enum(tool: &str, property: &str) -> Vec<String> {
        let tools = tools();
        let tool = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == tool)
            .unwrap_or_else(|| panic!("no tool {tool}"));
        let property = &tool["inputSchema"]["properties"][property];
        let values = property["enum"]
            .as_array()
            .or_else(|| property["items"]["enum"].as_array())
            .unwrap_or_else(|| panic!("no enum: {property}"));
        values
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn schema_enums_match_the_values_the_server_accepts() {
        let agent_clients: Vec<&str> = ClientKind::with_agents().map(ClientKind::token).collect();
        assert_eq!(schema_enum("list_models", "client"), owned(&agent_clients));
        assert_eq!(
            schema_enum("list_models", "tier"),
            owned(&crate::vault::TIERS)
        );
        assert_eq!(
            schema_enum("publish_agent", "tier"),
            owned(&crate::vault::TIERS)
        );
        assert_eq!(
            schema_enum("publish_agent", "tools"),
            owned(&crate::vault::TOOLS)
        );
        assert_eq!(
            schema_enum("publish_agent", "effort"),
            owned(&crate::vault::EFFORTS)
        );
    }
}
