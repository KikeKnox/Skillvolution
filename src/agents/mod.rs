//! Subagent files generated from vault agents (and the built-in tier agents) for Claude
//! Code and OpenCode: rendering, the marker that tells our files from the user's, and the
//! `add` / `remove` / `sync` / `import` operations behind `skillvolution agents`.
//!
//! A generated file carries `<!-- skillvolution-managed:agent:<id>:v<N>:<hash8> -->` right
//! after its frontmatter. The hash covers the whole file except marker lines, so a hand
//! edit is detected and never overwritten.

use crate::{clients::AgentSpec, setup::ClientKind};
use anyhow::Result;
use std::path::{Path, PathBuf};

mod import;
mod install;
mod marker;
mod models;
mod plan;
mod render;
mod resolve;
mod sync;

pub use import::{Imported, import};
pub use install::{
    InstallOptions, InstallReport, InstalledFile, add, add_with_changes, install, remove,
    remove_with_changes,
};
pub use marker::{FileState, Marker, file_state, managed_files};
pub use models::{TierModel, current_effort, model_for, model_warning, models_table, tier_models};
pub use plan::{
    claude_agent_dirs, configured_targets, install_scope, is_outdated, managed_agent_version,
};
pub use render::render;
pub use resolve::{Agent, builtin, builtin_source, resolve};
pub(crate) use resolve::{canonical, same_dir};
pub use sync::{
    AgentChange, Refresh, log_agent_events, refresh_outdated, retire_project_copies, sync,
    sync_with_changes,
};
pub(crate) use sync::{left_behind_note, session_levels};

pub const BUILTINS: [(&str, &str); 3] = [
    (
        "sv-high",
        include_str!("../../assets/agents/sv-high/AGENT.md"),
    ),
    (
        "sv-mid",
        include_str!("../../assets/agents/sv-mid/AGENT.md"),
    ),
    (
        "sv-low",
        include_str!("../../assets/agents/sv-low/AGENT.md"),
    ),
];
/// Bump when a built-in asset changes so `sync` regenerates it.
pub const BUILTIN_VERSION: i64 = 1;

/// A client that supports subagents: a `ClientKind` whose spec has an `AgentSpec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target(ClientKind);

#[allow(non_upper_case_globals)]
impl Target {
    pub const ClaudeCode: Target = Target(ClientKind::ClaudeCode);
    pub const OpenCode: Target = Target(ClientKind::OpenCode);

    /// Every client with subagents, in registry order.
    pub fn all() -> impl Iterator<Item = Target> {
        ClientKind::with_agents().map(Target)
    }

    pub fn from_token(token: &str) -> Option<Target> {
        Target::all().find(|t| t.token() == token)
    }

    pub fn from_kind(kind: ClientKind) -> Option<Target> {
        Target::all().find(|t| t.0 == kind)
    }

    pub fn token(self) -> &'static str {
        self.0.token()
    }

    pub fn display_name(self) -> &'static str {
        self.0.display_name()
    }

    pub fn kind(self) -> ClientKind {
        self.0
    }

    fn spec(self) -> &'static AgentSpec {
        self.0
            .spec()
            .agents
            .as_ref()
            .expect("a Target is a client with an AgentSpec")
    }

    /// Where this client reads agents: the project's own directory, or the per-user one
    /// when `project` is `None`.
    pub fn dir(self, project: Option<&Path>) -> Result<PathBuf> {
        (self.spec().dirs)(project)
    }
}
