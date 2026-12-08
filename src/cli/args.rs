use super::hook::{AnyClient, HookEvent};
use clap::Subcommand;
use skillvolution::setup;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum TelemetryCommand {
    /// Summarize usage: searches without results, skills loaded without a report, usage by
    /// client, agent and model, and errors, over all projects.
    ///
    /// --json prints one object: since (UTC start of the window), events, searches,
    /// searches_empty, searches_without_results [{name, count}], loaded_without_report
    /// [{id, version, unreported, loaded}], usage {sessions_by_client, loads_by_client,
    /// delegations_by_agent, delegations_by_model, delegations_by_client} (each
    /// [{name, count}]), and errors [{kind, source, class, count}]. Each list keeps its top 10.
    Summary {
        /// Window start: YYYY-MM-DD, or a number of days such as 7d.
        #[arg(long, default_value = skillvolution::vault::DEFAULT_SINCE, value_name = "DATE|Nd")]
        since: String,
        /// Print the summary as JSON instead of the readable form.
        #[arg(long)]
        json: bool,
    },
    /// Lifetime usage, from permanent totals that outlive the 180-day event retention:
    /// over every project, or for one skill or agent with ID (its creation and version
    /// dates, uses per version, projects, recorded events by kind, uses by client, outcomes).
    ///
    /// --json prints, without ID: {first_at, last_at, events, projects, events_by_kind,
    /// sessions_by_client, searches, searches_empty, loads_by_skill, delegations_by_agent,
    /// delegations_by_model, errors} (lists are [{name, count}], top 10). With ID: {id,
    /// kind, created_at, versions [{version, created_at, status, uses}], first_used,
    /// last_used, uses, projects, counts, uses_by_client, outcomes {helped, failed,
    /// not_applicable}}.
    History {
        /// A skill or agent id.
        id: Option<String>,
        /// Print the history as JSON instead of the readable form.
        #[arg(long)]
        json: bool,
    },
    /// List recorded events, newest first.
    ///
    /// --json prints an array of {at, kind, client, client_version, project, session,
    /// subject, version, data}.
    Events {
        /// Only events of this kind (search, suggest, load, delegation, mcp_error, ...).
        #[arg(long)]
        kind: Option<String>,
        /// Only events since YYYY-MM-DD or a number of days such as 7d.
        #[arg(long, value_name = "DATE|Nd")]
        since: Option<String>,
        /// Most events to list.
        #[arg(long, default_value_t = 100)]
        limit: i64,
        /// Print the events as JSON instead of one line each.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum System1Command {
    /// Install the System 1 daemon and its model, and enable System 1.
    Install {
        /// Copy this daemon binary instead of downloading the release (development and CI).
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
        /// Leave `enabled` as it is instead of turning System 1 on (what `update` does).
        #[arg(long)]
        keep_enabled_state: bool,
    },
    /// Delete the System 1 files and disable it. The vault is not touched.
    Remove,
    /// Turn System 1 on again after `disable`.
    Enable,
    /// Turn System 1 off and keep its files.
    Disable,
    /// Show whether System 1 is installed, enabled and running.
    Status,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Start the MCP server on stdio.
    Serve {
        /// Project key used for project-scoped skills and outcome records.
        /// Detected automatically from the working directory's git root when omitted,
        /// or from CLAUDE_PROJECT_DIR.
        #[arg(long)]
        project: Option<String>,
        /// The client that runs this server (setup passes it): the one `install_agent`
        /// and `list_models` act for, and the client recorded on its usage events.
        #[arg(long, value_enum)]
        client: Option<AnyClient>,
    },
    /// Show one revision: its status, evidence, and a diff against its base.
    Show {
        /// Skill id.
        id: String,
        /// Revision to show; defaults to the skill's latest revision.
        #[arg(long, value_name = "VERSION")]
        version: Option<i64>,
        /// Print the full revision as JSON instead of the readable summary.
        #[arg(long)]
        json: bool,
    },
    /// Hide a skill from search without deleting its history.
    Deprecate {
        /// Skill id.
        id: String,
    },
    /// Make a deprecated skill searchable again.
    Undeprecate {
        /// Skill id.
        id: String,
    },
    /// Summarize skill outcomes, or list the outcome log of one skill.
    Outcomes {
        /// Skill id; omit to summarize all skills.
        id: Option<String>,
        /// Only skills whose current version has failures.
        #[arg(long, conflicts_with = "id")]
        failing: bool,
        /// Only skills whose current version was loaded with get_skill in a
        /// project and day that never reported an outcome for it.
        #[arg(long, conflicts_with = "id")]
        unreported: bool,
        /// Print the outcome log as JSON instead of the readable summary.
        #[arg(long)]
        json: bool,
    },
    /// Read the local usage telemetry (nothing is ever sent anywhere).
    #[command(subcommand)]
    Telemetry(TelemetryCommand),
    /// Hook entry points for Claude Code, Devin CLI, Codex CLI, Gemini CLI, and Cursor.
    #[command(subcommand)]
    Hook(HookEvent),
    /// Configure AI clients to use the vault (per user by default), or remove it.
    ///
    /// Global setup is the default: it detects the installed clients, asks which to
    /// configure, and is shared by every project. Use --project for one project's own
    /// files, --remove to undo, or --dry-run to preview the changes.
    Setup(setup::SetupArgs),
    /// Manage System 1, the local model that ranks skills for a task.
    #[command(subcommand)]
    System1(System1Command),
    /// Permanently delete a skill, or one of its revisions, with its outcomes.
    Purge {
        /// Skill id.
        id: String,
        /// Delete only this revision instead of the whole skill.
        #[arg(long, value_name = "VERSION")]
        version: Option<i64>,
        /// Purge even if published agents list this skill in `skills`.
        #[arg(long)]
        force: bool,
    },
    /// Write every skill, revision, and outcome as JSON.
    Export {
        /// Output file; defaults to stdout.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Merge a JSON document written by `export` into the vault.
    Import {
        /// File written by `export`.
        path: PathBuf,
    },
    /// Write a consistent copy of the vault database to a new file.
    Backup {
        /// Destination file; must not exist.
        path: PathBuf,
    },
    /// Check the vault and the client configurations setup wrote.
    Doctor {
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        /// Repair what can be repaired safely, then check again.
        #[arg(long)]
        fix: bool,
    },
    /// Publish a SKILL.md or AGENT.md file to the vault yourself (you are the evaluator).
    Publish {
        /// A SKILL.md or AGENT.md file, a directory containing one, or a directory of
        /// subdirectories (every PATH/*/SKILL.md and PATH/*/AGENT.md is published;
        /// e.g. ~/.claude/skills).
        path: PathBuf,
        /// Skill id; overrides the `name` in the frontmatter.
        #[arg(long)]
        id: Option<String>,
        /// `global` or `project`; overrides the frontmatter `scope:` (default global).
        #[arg(long, value_enum)]
        scope: Option<PublishScope>,
        /// Project key for `--scope project`; detected like `serve` when omitted.
        #[arg(long)]
        project: Option<String>,
        /// Evidence recorded with the revision.
        #[arg(
            long,
            default_value = "Published manually with `skillvolution publish` by the user."
        )]
        evidence: String,
        /// Allow publishing a new version of an existing skill; also overrides the
        /// proven-version guard (the replaced version keeps its record at half weight in ranking).
        #[arg(long)]
        replace: bool,
    },
    /// Search the vault (like the MCP search_skills tool).
    Search {
        /// Keywords.
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: i64,
        /// Project key; detected like `serve` when omitted.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the skills (or agents) visible from the project.
    List {
        /// `skill` (default) or `agent`.
        #[arg(long, value_enum, default_value_t = ListKind::Skill)]
        kind: ListKind,
        /// Project key; detected like `serve` when omitted.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print a skill as SKILL.md (an agent as AGENT.md) that `publish --replace` accepts; records nothing.
    Get {
        /// Skill id.
        id: String,
        /// Version to print; defaults to the current one.
        #[arg(long, value_name = "VERSION")]
        version: Option<i64>,
        /// Project key; detected like `serve` when omitted.
        #[arg(long)]
        project: Option<String>,
    },
    /// Generate subagent files for Claude Code and OpenCode from vault agents.
    #[command(subcommand)]
    Agents(AgentsCommand),
    /// Move the vault database to a new local path and repoint configured clients.
    Relocate {
        /// New database path.
        path: PathBuf,
    },
    /// Install the latest release (or --version) over this binary, after backing up the
    /// vault, then refresh the configured clients with the new binary's `doctor --fix`.
    /// Only for a copy installed with install.sh / install.ps1.
    Update {
        /// Install this release instead of the latest (`0.8.0` or `v0.8.0`); never older
        /// than the running version.
        #[arg(long)]
        version: Option<String>,
        /// Only say whether a newer release is available.
        #[arg(long)]
        check: bool,
        /// Install without running `doctor --fix` afterwards.
        #[arg(long)]
        no_setup: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum AgentsCommand {
    /// Show the tier-to-model mapping, or change it with `models set`.
    Models {
        #[command(subcommand)]
        action: Option<ModelsAction>,
    },
    /// Write agent files (vault agents or built-in sv-high, sv-mid, sv-low) for the
    /// configured clients.
    Add {
        /// Agent ids.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Write to the per-user directories instead of the current project's.
        #[arg(long, conflicts_with = "project")]
        global: bool,
        /// Project key for project-scoped agents; detected like `serve` when omitted. Must
        /// be the project of the directory you run this from.
        #[arg(long)]
        project: Option<String>,
        /// Overwrite a file that was not generated by skillvolution, or a generated one
        /// edited by hand, after saving a numbered `.skillvolution.bak` backup.
        #[arg(long)]
        force: bool,
    },
    /// Delete generated agent files that were not edited by hand.
    Remove {
        /// Agent ids.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Look in the per-user directories instead of the current project's.
        #[arg(long)]
        global: bool,
    },
    /// Regenerate installed agent files from the vault (a dry run unless --apply).
    Sync {
        /// Write the changes.
        #[arg(long)]
        apply: bool,
        /// Use the per-user directories instead of the current project's.
        #[arg(long, conflicts_with = "project")]
        global: bool,
        /// Project key for project-scoped agents; detected like `serve` when omitted.
        #[arg(long)]
        project: Option<String>,
        /// With --apply: also regenerate files edited by hand, after a backup.
        #[arg(long, requires = "apply")]
        force: bool,
    },
    /// Show or change when a global-scope vault agent is promoted to a per-user install,
    /// and list the current candidates and the agents already promoted. An agent is
    /// promoted when it was used (delegated to after its install in that project) in at
    /// least --min-share percent of the active projects (those with any Skillvolution
    /// event still kept), in at least --min-projects projects, with a mean of at least
    /// --min-delegations delegations per using project. There is no time window: every
    /// event the vault keeps counts. Checked once a day at session start, and by `doctor`
    /// (which promotes only with --fix). Without options, shows the current values.
    Promotion {
        /// Percent of the active projects that must use the agent (1 to 100). Default 75.
        #[arg(long)]
        min_share: Option<i64>,
        /// Distinct projects that must use the agent. Default 6 (more than 5).
        #[arg(long)]
        min_projects: Option<i64>,
        /// Mean delegations per using project. Default 3.
        #[arg(long)]
        min_delegations: Option<i64>,
    },
    /// Turn a Claude Code agent file (or a directory of them) into AGENT.md for `publish`.
    Import {
        /// A Claude Code agent file, or a directory of *.md files.
        path: PathBuf,
        /// Write DIR/<id>/AGENT.md files (required for a directory); never overwrites.
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub(crate) enum ModelsAction {
    /// Map a tier to a model for a client.
    Set {
        /// `claude-code` or `opencode`.
        client: String,
        /// `high`, `mid` or `low`.
        tier: String,
        /// Model name as the client expects it, e.g. `opus` (Claude Code) or
        /// `anthropic/claude-sonnet-4-5` (OpenCode).
        model: String,
        /// `low`, `medium`, `high`, `xhigh` or `max`. Without it the current effort of
        /// the mapping (stored, else the tier default) is kept.
        #[arg(long)]
        effort: Option<String>,
    },
    /// Delete the priority-0 mapping so the tier reverts to the next ranked model, its
    /// default, or none.
    Unset {
        /// `claude-code` or `opencode`.
        client: String,
        /// `high`, `mid` or `low`.
        tier: String,
    },
    /// Add a ranked model for a tier (lower priority is preferred).
    Add {
        /// `claude-code` or `opencode`.
        client: String,
        /// `high`, `mid` or `low`.
        tier: String,
        /// Model as written to the file, e.g. `opus` or `anthropic/claude-sonnet-4-5`.
        model: String,
        /// Provider; `anthropic` for Claude Code, else the `provider/` of an OpenCode model.
        #[arg(long)]
        provider: Option<String>,
        /// `low`, `medium`, `high`, `xhigh` or `max`.
        #[arg(long)]
        effort: Option<String>,
        /// Lower is preferred. Default: after the tier's last model.
        #[arg(long)]
        priority: Option<i64>,
    },
    /// Delete the stored model rows matching CLIENT TIER MODEL.
    Remove(ModelRef),
    /// Let a disabled model be chosen again.
    Enable(ModelRef),
    /// Stop choosing a model without deleting it.
    Disable(ModelRef),
}

/// Names the stored rows `models remove`, `enable` and `disable` act on.
#[derive(clap::Args)]
pub(crate) struct ModelRef {
    /// `claude-code` or `opencode`.
    pub(crate) client: String,
    /// `high`, `mid` or `low`.
    pub(crate) tier: String,
    /// The model exactly as stored.
    pub(crate) model: String,
    /// Only the row with this provider.
    #[arg(long)]
    provider: Option<String>,
    /// Only the row with this effort.
    #[arg(long)]
    effort: Option<String>,
}

impl ModelRef {
    pub(crate) fn selector(&self) -> skillvolution::vault::ModelSelector<'_> {
        skillvolution::vault::ModelSelector {
            client: &self.client,
            tier: &self.tier,
            model: &self.model,
            provider: self.provider.as_deref(),
            effort: self.effort.as_deref(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum PublishScope {
    Global,
    Project,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ListKind {
    Skill,
    Agent,
}

impl ListKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ListKind::Skill => "skill",
            ListKind::Agent => "agent",
        }
    }
}
