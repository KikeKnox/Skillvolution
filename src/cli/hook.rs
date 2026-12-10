use super::common::{open, read_stdin, resolve_project, validate_project};
use anyhow::{Context, Result};
use clap::Subcommand;
use skillvolution::{
    clients::{ClientKind, ContinueOutput, HookCommand, HookCommands, SessionOutput, StopJudgment},
    hook, system1,
};
use std::{path::PathBuf, sync::LazyLock};

/// The client emitting a hook payload: payloads and blocking conventions differ.
/// `claude-code` scans a transcript and makes Claude continue via
/// `hookSpecificOutput.additionalContext` JSON on stdout; every other client
/// tracks per-session flags from `tool-use` and asks to continue with its own
/// JSON on stdout (`{"decision":"block"}` for Devin and Codex, `{"decision":"deny"}`
/// for Gemini CLI's AfterAgent, `{"followup_message"}` for Cursor). Each of these
/// conventions is read from the client's `HookSpec`; the accepted `--client` tokens
/// are those of the clients whose hooks are `hook` commands (every client but
/// OpenCode, whose plugin handles its own events).
#[derive(Clone, Copy)]
pub(crate) struct HookClient(ClientKind);

impl HookClient {
    const CLAUDE_CODE: Self = Self(ClientKind::ClaudeCode);
    const DEVIN: Self = Self(ClientKind::Devin);

    /// The `hook` commands of this client; every `HookClient` has them.
    fn commands(self) -> &'static HookCommands {
        self.0
            .spec()
            .hooks
            .commands
            .as_ref()
            .expect("a HookClient's hooks are hook commands")
    }

    /// The file-editing tool names `tool-use` counts as work for this client.
    fn work_tools(self) -> &'static [&'static str] {
        self.0.spec().hooks.work_tools
    }

    /// The SessionStart output that injects `context` into this client's session.
    fn session_context(self, context: String) -> String {
        match self.commands().session_output {
            SessionOutput::HookSpecificOutput => serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": context,
                }
            })
            .to_string(),
            SessionOutput::AdditionalContext => {
                serde_json::json!({ "additional_context": context }).to_string()
            }
        }
    }

    /// The prompt-submit event whose `hookSpecificOutput.additionalContext` this client
    /// adds to the model's context: UserPromptSubmit for Claude Code, Codex, and Devin,
    /// BeforeAgent for Gemini CLI. `None` for Cursor, whose beforeSubmitPrompt can only
    /// allow or block the prompt, not add context to it.
    fn prompt_event(self) -> Option<&'static str> {
        self.commands().event(HookCommand::Prompt)
    }
}

/// The Stop output asking a flag-tracked client to continue with `reason`.
fn continue_with(output: ContinueOutput, reason: &str) -> serde_json::Value {
    match output {
        ContinueOutput::Block => serde_json::json!({"decision": "block", "reason": reason}),
        ContinueOutput::Deny => serde_json::json!({"decision": "deny", "reason": reason}),
        ContinueOutput::FollowupMessage => serde_json::json!({ "followup_message": reason }),
    }
}

/// Any client's `--client` token (`serve`, `hook session-start`).
#[derive(Clone, Copy)]
pub(crate) struct AnyClient(pub(crate) ClientKind);

impl AnyClient {
    const CLAUDE_CODE: Self = Self(ClientKind::ClaudeCode);

    /// The SessionStart output that injects `context`: the client's own hook convention,
    /// or `hookSpecificOutput` for a client whose hooks are not `hook` commands (the
    /// OpenCode plugin reads that form).
    fn session_context(self, context: String) -> String {
        if self.0.spec().hooks.commands.is_some() {
            return HookClient(self.0).session_context(context);
        }
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": context,
            }
        })
        .to_string()
    }

    /// The prompt-submit event `hook prompt` names in its output: the client's own
    /// (`HookClient::prompt_event`), or `UserPromptSubmit` for a client whose hooks are not
    /// `hook` commands (the OpenCode plugin reads only `additionalContext`).
    fn prompt_event(self) -> Option<&'static str> {
        if self.0.spec().hooks.commands.is_some() {
            return HookClient(self.0).prompt_event();
        }
        Some("UserPromptSubmit")
    }
}

impl clap::ValueEnum for AnyClient {
    fn value_variants<'a>() -> &'a [Self] {
        static VARIANTS: LazyLock<Vec<AnyClient>> =
            LazyLock::new(|| ClientKind::ALL.into_iter().map(AnyClient).collect());
        &VARIANTS
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(clap::builder::PossibleValue::new(self.0.token()))
    }
}

impl clap::ValueEnum for HookClient {
    fn value_variants<'a>() -> &'a [Self] {
        static VARIANTS: LazyLock<Vec<HookClient>> = LazyLock::new(|| {
            ClientKind::ALL
                .into_iter()
                .filter(|kind| kind.spec().hooks.commands.is_some())
                .map(HookClient)
                .collect()
        });
        &VARIANTS
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(clap::builder::PossibleValue::new(self.0.token()))
    }
}

#[derive(Subcommand)]
pub(crate) enum HookEvent {
    /// Print the session context: a short pointer to the vault for clients that get
    /// suggestions with each prompt (plus agent upkeep notices), or the skill catalog for
    /// the rest. Runs after updating stale managed agent files, retiring project copies
    /// of promoted agents and, once a day, promoting heavily used agents to per-user.
    SessionStart {
        /// Project key for project-scoped skills.
        /// Detected automatically from the working directory's git root when omitted,
        /// or from CLAUDE_PROJECT_DIR.
        #[arg(long)]
        project: Option<String>,
        /// The client emitting the hook: claude-code, devin, codex, gemini, cursor, or
        /// opencode (its plugin). Defaults to claude-code.
        #[arg(long, value_enum, default_value_t = AnyClient::CLAUDE_CODE)]
        client: AnyClient,
        /// The session is a subagent's (the OpenCode plugin passes it for child
        /// sessions): print the skills catalog only, with no agents block and no agent
        /// upkeep.
        #[arg(long)]
        subagent: bool,
    },
    /// Suggest the vault skills matching the submitted prompt (UserPromptSubmit, or
    /// Gemini CLI's BeforeAgent); prints nothing when none is relevant.
    Prompt {
        /// Project key for project-scoped skills.
        /// Detected automatically from the working directory's git root when omitted,
        /// or from CLAUDE_PROJECT_DIR.
        #[arg(long)]
        project: Option<String>,
        /// The client emitting the hook: claude-code, devin, codex, gemini, or opencode
        /// (its plugin); cursor cannot inject prompt context. Defaults to claude-code.
        #[arg(long, value_enum, default_value_t = AnyClient::CLAUDE_CODE)]
        client: AnyClient,
    },
    /// Record a delegation a client's plugin saw (the OpenCode plugin): reads
    /// `{"agent", "model"?, "session"?}` JSON on stdin and prints nothing.
    Delegation {
        /// Project key. Detected like `hook prompt` when omitted.
        #[arg(long)]
        project: Option<String>,
        /// The client whose plugin saw the delegation (opencode).
        #[arg(long, value_enum)]
        client: AnyClient,
    },
    /// Record a review reminder a client's plugin added (the OpenCode plugin): reads
    /// `{"session"?}` JSON on stdin and prints nothing.
    Reminder {
        /// Project key. Detected like `hook prompt` when omitted.
        #[arg(long)]
        project: Option<String>,
        /// The client whose plugin added the reminder (opencode).
        #[arg(long, value_enum)]
        client: AnyClient,
    },
    /// Record work/review tool calls for a session (PostToolUse of the flag-tracked
    /// clients: Devin, Codex, Gemini CLI, Cursor).
    ToolUse {
        /// The client emitting the hook: claude-code, devin, codex, gemini, or cursor.
        /// Defaults to devin.
        #[arg(long, value_enum, default_value_t = HookClient::DEVIN)]
        client: HookClient,
    },
    /// Ask for an evolution review after unreviewed work.
    Stop {
        /// Project key, used by the claude-code client to tell which delegated agents are
        /// vault agents. Detected like `hook prompt` when omitted.
        #[arg(long)]
        project: Option<String>,
        /// The client emitting the hook: claude-code, devin, codex, gemini, or cursor.
        /// Defaults to claude-code.
        #[arg(long, value_enum, default_value_t = HookClient::CLAUDE_CODE)]
        client: HookClient,
    },
    /// Drop a session's hook state (Devin SessionEnd).
    SessionEnd,
    /// Approve the tools the evolution flow needs (Devin PermissionRequest).
    Approve,
}

impl HookEvent {
    /// The hook's name and the client that emitted it, for `hook_error` events.
    pub(crate) fn origin(&self) -> (&'static str, Option<ClientKind>) {
        match self {
            HookEvent::SessionStart { client, .. } => ("session-start", Some(client.0)),
            HookEvent::Prompt { client, .. } => ("prompt", Some(client.0)),
            HookEvent::Delegation { client, .. } => ("delegation", Some(client.0)),
            HookEvent::Reminder { client, .. } => ("reminder", Some(client.0)),
            HookEvent::ToolUse { client } => ("tool-use", Some(client.0)),
            HookEvent::Stop { client, .. } => ("stop", Some(client.0)),
            HookEvent::SessionEnd => ("session-end", None),
            HookEvent::Approve => ("approve", None),
        }
    }
}

/// Records a `hook_error` event (hook and error class, never the message). Best effort:
/// when the vault itself cannot be opened there is nowhere to record it.
pub(crate) fn log_hook_error(
    db: &Option<PathBuf>,
    hook: &str,
    client: Option<ClientKind>,
    error: &anyhow::Error,
) {
    if let Ok(vault) = open(db) {
        vault.log_event(
            skillvolution::vault::Event::new("hook_error")
                .client(client)
                .data(serde_json::json!({
                    "hook": hook,
                    "class": skillvolution::vault::error_class(error),
                })),
        );
    }
}

/// The project directory a hook works in: the git repository holding the current
/// directory, else `CLAUDE_PROJECT_DIR`.
fn hook_project_dir() -> Option<PathBuf> {
    std::env::current_dir()
        .ok()
        .as_deref()
        .and_then(skillvolution::project::repo_dir)
        .or_else(|| {
            std::env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
        })
}

pub(crate) fn run_hook(event: HookEvent, db: &Option<PathBuf>) -> Result<()> {
    match event {
        HookEvent::SessionStart {
            project,
            client,
            subagent,
        } => {
            validate_project(&project)?;
            let project = resolve_project(project)?;
            let project_dir = hook_project_dir();
            let context = hook::session_start_recorded(
                &open(db)?,
                project.as_deref(),
                project_dir.as_deref(),
                client.0,
                subagent,
            )?;
            print!("{}", client.session_context(context));
        }
        HookEvent::Prompt { project, client } => {
            // Drain the payload before anything can fail: exiting with it unread breaks
            // the pipe under a client (or test) that is still writing it.
            let input = read_stdin()?;
            validate_project(&project)?;
            let event = client
                .prompt_event()
                .context("this client's prompt hook cannot inject context")?;
            let project = resolve_project(project)?;
            if let Some(context) = hook::prompt_recorded(
                &open(db)?,
                project.as_deref(),
                &input,
                client.0,
                system1::enabled_waits().as_ref(),
            )? {
                println!(
                    "{}",
                    serde_json::json!({
                        "hookSpecificOutput": {
                            "hookEventName": event,
                            "additionalContext": context,
                        }
                    })
                );
            }
        }
        HookEvent::Delegation { project, client } => {
            let input = read_stdin()?;
            validate_project(&project)?;
            let project = resolve_project(project)?;
            hook::plugin_delegation(&open(db)?, project.as_deref(), &input, client.0)?;
        }
        HookEvent::Reminder { project, client } => {
            let input = read_stdin()?;
            validate_project(&project)?;
            let project = resolve_project(project)?;
            hook::plugin_reminder(&open(db)?, project.as_deref(), &input, client.0)?;
        }
        HookEvent::ToolUse { client } => {
            hook::tool_use(&open(db)?, &read_stdin()?, client.work_tools())?
        }
        HookEvent::Stop { project, client } => {
            let input = read_stdin()?;
            validate_project(&project)?;
            match client.commands().stop {
                StopJudgment::Transcript => {
                    let project = resolve_project(project)?;
                    let project_dir = hook_project_dir();
                    let dirs = skillvolution::agents::claude_agent_dirs(project_dir.as_deref());
                    let hooks = &client.0.spec().hooks;
                    if let Some(reason) = hook::transcript_stop_as(
                        &open(db)?,
                        &input,
                        project.as_deref(),
                        &dirs,
                        hooks,
                        Some(client.0),
                    )? {
                        // additionalContext on stdout (exit 0) makes Claude continue the
                        // same turn, like decision:block, and the continued stop arrives
                        // with stop_hook_active=true; unlike decision:block, it shows no
                        // "Stop hook error" notification.
                        println!(
                            "{}",
                            serde_json::json!({
                                "hookSpecificOutput": {
                                    "hookEventName": "Stop",
                                    "additionalContext": reason
                                }
                            })
                        );
                    }
                }
                StopJudgment::Flags(output) => {
                    let project = resolve_project(project).ok().flatten();
                    if let Some(reason) =
                        hook::devin_stop_as(&open(db)?, &input, project.as_deref(), Some(client.0))?
                    {
                        println!("{}", continue_with(output, reason));
                    }
                }
            }
        }
        HookEvent::SessionEnd => hook::devin_session_end(&open(db)?, &read_stdin()?)?,
        HookEvent::Approve => {
            if let Some(reason) = hook::devin_approve(&read_stdin()?)? {
                println!(
                    "{}",
                    serde_json::json!({"decision": "approve", "reason": reason})
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::HookClient;
    use clap::ValueEnum;

    #[test]
    fn hook_clients_are_the_registry_clients_with_hook_commands() {
        let tokens: Vec<String> = HookClient::value_variants()
            .iter()
            .map(|client| client.to_possible_value().unwrap().get_name().to_owned())
            .collect();
        assert_eq!(
            tokens,
            ["claude-code", "devin", "codex", "gemini", "cursor"]
        );
    }
}
