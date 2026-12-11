mod compare;
pub use compare::{Candidate, Match, Resemblance, resembling};
mod dispatch;
mod system1_search;
mod tools;

#[cfg(test)]
pub(crate) use tools::tools;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Read, Write},
    path::PathBuf,
};

use crate::clients::ClientKind;
use crate::system1;
use crate::vault::{AgentMeta, Vault};

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const SERVER_NAME: &str = "skillvolution";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// A request line larger than this is refused outright rather than buffered
/// in full; 4 MiB comfortably covers the largest legitimate tool call
/// (`content` alone is capped at 65,536 bytes) with headroom to spare.
const MAX_LINE_BYTES: u64 = 4 * 1024 * 1024;
/// Matches `validate_id` in `vault/mod.rs`: lowercase letters and digits,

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
    /// The vault entries the evaluator compared this candidate with.
    #[serde(default)]
    compared_with: Vec<String>,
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
    #[serde(default)]
    compared_with: Vec<String>,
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
            compared_with: self.compared_with,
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
    /// Whether System 1 was enabled when this server started: the search tools then ask
    /// for long descriptions, whatever happens to System 1 later.
    system1_at_start: bool,
    /// The connection to the System 1 daemon, kept until this process exits; `None` when
    /// it was never opened or broke, in which case the next search tries again.
    system1: Option<system1::Client>,
}

pub fn serve(vault: Vault, context: ServerContext) -> Result<()> {
    let system1_at_start = system1::is_enabled();
    let system1 = if system1_at_start {
        vault.path().and_then(system1_search::connect)
    } else {
        None
    };
    let mut server = Server {
        vault,
        project: context.project,
        project_dir: context.project_dir,
        client: context.client,
        system1_at_start,
        system1,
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
        "instructions": "Call search_skills before starting non-trivial work, writing `query` as that tool asks (matching skills may also be suggested with each request), \
            and get_skill to load a match's body; tell the user in one line which skill (id and version) you are applying. \
            Every skill loaded with get_skill needs a report: after applying it, call report_skill_outcome so future rankings reflect what happened. \
            When you hit something you don't know how to do, follow the skill-acquisition skill: search the vault first, then research and verify. \
            Only call publish_skill after a fresh subagent following the skill-evaluation skill has judged the lesson worth keeping, comparing it first with compare_candidate. \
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
mod tests;
