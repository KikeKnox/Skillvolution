//! Global (per-user) setup: writes to the user's config directories instead of a
//! project, and registers the Claude Code MCP server via the `claude` CLI instead of
//! editing `~/.claude.json` (see `claude_cli`).

use super::{
    ClientKind, Clients, Scope, absolutize, claude, hooks, prompt, record_client_versions,
    resolve_db, write_clients,
};
use crate::config;
use crate::vault::{self, Vault};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Determines which clients to configure (detecting and asking when `clients` is
/// `None`, since `--client` was omitted), resolves the vault path — asking about it
/// too, right after, when neither `--db` nor `SKILLVOLUTION_DB` already picked one —
/// and writes every selected client's files.
pub fn run(clients: Option<Clients>, bin: &Path, db_flag: Option<PathBuf>) -> Result<()> {
    let selected = match clients {
        Some(clients) => clients,
        None => select_detected(),
    };

    // The vault is created even if nothing ends up configured below (matching setup's
    // long-standing behavior of always provisioning `--db` up front).
    let db_flag_given = db_flag.is_some();
    let db = resolve_global_db(db_flag)?;
    hooks::require_utf8(bin, "--bin")?;
    hooks::require_utf8(&db, "--db")?;
    let vault = Vault::open(&db).with_context(|| format!("open {}", db.display()))?;
    vault::warn_if_unsafe(&db);
    if db_flag_given || !env_db_set() {
        record_in_config_if_not_default(&db)?;
    }

    if !selected.is_empty() {
        configure(selected, bin, &db, &vault)?;
    }
    offer_system1(&db);
    Ok(())
}

/// Writes every selected client's files and registers Claude Code's MCP server.
fn configure(selected: Clients, bin: &Path, db: &Path, vault: &Vault) -> Result<()> {
    if selected.contains(ClientKind::ClaudeCode) {
        claude::warn_about_project_install();
    }
    write_clients(selected, Scope::Global, bin, db)?;
    record_client_versions(vault, selected);
    for kind in selected.iter() {
        println!("{}", summary(kind));
        if kind == ClientKind::ClaudeCode {
            println!("{}", claude::register_mcp(bin, db)?);
        }
    }
    Ok(())
}

/// Offers System 1 (installs it unless declined) when it is not installed yet. An installed
/// one, enabled or not, is left alone and nothing is printed.
fn offer_system1(db: &Path) {
    let installed = crate::system1::binary_path().is_ok_and(|path| path.exists());
    offer_system1_with(installed, prompt::choose_system1, || {
        crate::system1::install::install(None, true, db)
    });
}

/// `offer_system1` with its choice and installer injected. A failed install only warns.
fn offer_system1_with(
    installed: bool,
    choose: impl FnOnce() -> prompt::System1Choice,
    install: impl FnOnce() -> Result<()>,
) {
    if installed {
        return;
    }
    match choose() {
        prompt::System1Choice::Skip => println!(
            "Skipped System 1 (local semantic search): run `skillvolution system1 install` to add it."
        ),
        prompt::System1Choice::Install => {
            println!(
                "Installing System 1 (local semantic search); it downloads a model of a few hundred MB..."
            );
            if let Err(err) = install() {
                eprintln!(
                    "warning: System 1 was not installed: {err:#}; run `skillvolution system1 install` later."
                );
            }
        }
    }
}

/// Detects which clients are installed and, on a terminal, asks which of those to
/// configure. Prints a one-line note for each skipped client, and for the two ways
/// ending up with none can happen (nothing detected, or everything declined). An empty
/// result means nothing gets configured; the caller still provisions the database.
fn select_detected() -> Clients {
    let detected: Clients = ClientKind::ALL
        .into_iter()
        .filter(|kind| kind.detect())
        .collect();
    if detected.is_empty() {
        println!(
            "No AI client detected; skipping setup (run `skillvolution setup --client <name>` after installing one)."
        );
        return Clients::default();
    }
    for kind in ClientKind::ALL {
        if !detected.contains(kind) {
            println!(
                "Skipped {}: not detected (run `skillvolution setup --client {}` after installing it).",
                kind.display_name(),
                kind.token()
            );
        }
    }
    let selected = prompt::choose_on_terminal(detected);
    for kind in detected.iter() {
        if !selected.contains(kind) {
            println!("Skipped {}: not selected.", kind.display_name());
        }
    }
    if selected.is_empty() {
        println!("No clients selected; nothing configured.");
    }
    selected
}

/// The vault path for global setup: `resolve_db` handles `--db` and `SKILLVOLUTION_DB`
/// as always, but when neither picked one, the platform default is offered to the user
/// first (interactively; see `prompt::choose_db_on_terminal`) before falling through to
/// `resolve_db` for its usual validation.
fn resolve_global_db(db_flag: Option<PathBuf>) -> Result<PathBuf> {
    if db_flag.is_some() || env_db_set() {
        return resolve_db(db_flag);
    }
    let default = crate::vault::default_database()?;
    let chosen = prompt::choose_db_on_terminal(&default);
    resolve_db(Some(chosen))
}

fn env_db_set() -> bool {
    std::env::var_os("SKILLVOLUTION_DB").is_some_and(|v| !v.is_empty())
}

/// Pins `db` as the CLI's vault in the global config unless it already is the default,
/// so commands run without `--db` keep finding the vault clients were pointed at.
fn record_in_config_if_not_default(db: &Path) -> Result<()> {
    if db == absolutize(&vault::default_database()?)? {
        return Ok(());
    }
    config::set_vault(&config::config_path()?, db)
}

/// The line printed once a client's global files are written.
fn summary(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::ClaudeCode => {
            "Configured Claude Code (global): skill, settings.json hooks + permissions."
        }
        ClientKind::OpenCode => {
            "Configured OpenCode (global): skill, config entry, AGENTS.md, plugin."
        }
        ClientKind::Devin => {
            "Configured Devin CLI (global): skill, mcp_config.json, config.json permissions + hooks, AGENTS.md."
        }
        ClientKind::Codex => {
            "Configured Codex CLI (global): skill, config.toml MCP entry, hooks.json, AGENTS.md."
        }
        ClientKind::Cursor => {
            "Configured Cursor (global): skill, mcp.json, hooks.json, cli-config.json permissions."
        }
        ClientKind::Gemini => {
            "Configured Gemini CLI (global): skill, settings.json hooks + MCP entry, GEMINI.md."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prompt::System1Choice::{Install, Skip};
    use std::cell::Cell;

    #[test]
    fn an_installed_system1_is_left_alone() {
        offer_system1_with(
            true,
            || panic!("must not choose"),
            || panic!("must not install"),
        );
    }

    #[test]
    fn a_failed_install_does_not_fail_setup() {
        let ran = Cell::new(false);
        offer_system1_with(
            false,
            || Install,
            || {
                ran.set(true);
                anyhow::bail!("offline")
            },
        );
        assert!(ran.get());
    }

    #[test]
    fn a_skip_installs_nothing() {
        offer_system1_with(false, || Skip, || panic!("must not install"));
    }
}
