use super::compare::CompareArgs;
use super::tools::tools;
use super::{
    GetArgs, InstallArgs, ModelsArgs, OutcomeArgs, PublishAgentArgs, PublishArgs, SearchArgs,
    Server, UsageArgs, initialize,
};
use crate::clients::ClientKind;
use crate::mcp_agents;
use crate::vault::{
    AgentMeta, DEFAULT_SINCE, Event, MAX_REASON_CHARS, Proposal, error_class, scrub_text,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use skillvolution_system1::protocol::Kind;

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
    pub(super) fn log(&self, event: Event<'_>) {
        self.vault
            .log_event(event.client(self.client).project(self.project.as_deref()));
    }

    pub(super) fn agent_scope(&self) -> mcp_agents::Scope<'_> {
        mcp_agents::Scope {
            project: self.project.as_deref(),
            project_dir: &self.project_dir,
            client: self.client,
        }
    }

    pub(super) fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, (i32, String)> {
        match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools(self.system1_at_start)})),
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
                Ok(self.search_skills(&args)?)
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
                Ok(self.search_agents(&args)?)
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
            "compare_candidate" => {
                let args: CompareArgs = serde_json::from_value(arguments).map_err(parse_error)?;
                Ok(self.compare_candidate(&args)?)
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
        let project = self.project.clone();
        let project = project.as_deref();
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
        // Field errors first, then the comparison, so neither hides the other.
        self.vault.check_proposal(&proposal, meta)?;
        let kind = if meta.is_some() {
            Kind::Agent
        } else {
            Kind::Skill
        };
        self.check_compared(args, kind, &args.compared_with)?;
        match meta {
            Some(meta) => self.vault.propose_agent(&proposal, meta),
            None => self.vault.propose(&proposal),
        }
    }
}
