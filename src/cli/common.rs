use anyhow::{Context, Result};
use serde::Serialize;
use skillvolution::vault::Vault;
use std::{io::Read, path::PathBuf};

/// `30d` or `30` as a number of days.
pub(crate) fn parse_days(text: &str) -> Result<i64> {
    let digits = text.trim().strip_suffix('d').unwrap_or(text.trim());
    digits
        .parse()
        .ok()
        .with_context(|| format!("invalid --window {text:?}: use a number of days like 30d"))
}

pub(crate) fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub(crate) fn validate_project(project: &Option<String>) -> Result<()> {
    if let Some(project) = project {
        skillvolution::vault::validate_id(project).context("invalid --project key")?;
    }
    Ok(())
}

/// Resolves the project key for `serve`, `hook session-start`, and `hook prompt`: an explicit
/// `--project` wins (already validated by `validate_project`); otherwise the
/// current directory is tried first, since that is where OpenCode and a
/// plain terminal start these processes. If the current directory is not a
/// repo, fall back to `CLAUDE_PROJECT_DIR` (set by Claude Code) — this covers
/// Claude Code starting a user-scope MCP server with its own config dir as
/// cwd, which is never a repo.
pub(crate) fn resolve_project(explicit: Option<String>) -> Result<Option<String>> {
    if explicit.is_some() {
        return Ok(explicit);
    }
    let cwd = std::env::current_dir().context("determine current directory")?;
    if let Some(project) = skillvolution::project::detect(&cwd) {
        return Ok(Some(project));
    }
    Ok(match std::env::var("CLAUDE_PROJECT_DIR") {
        Ok(dir) if !dir.is_empty() => skillvolution::project::detect(&PathBuf::from(dir)),
        _ => None,
    })
}

/// The directory `serve` installs project agents in: the git repository holding the
/// current directory, else that of `CLAUDE_PROJECT_DIR` (or that directory itself), else
/// the current directory; the same order as `resolve_project`.
pub(crate) fn resolve_project_dir() -> Result<PathBuf> {
    let cwd = std::env::current_dir().context("determine current directory")?;
    if let Some(repo) = skillvolution::project::repo_dir(&cwd) {
        return Ok(repo);
    }
    Ok(match std::env::var("CLAUDE_PROJECT_DIR") {
        Ok(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            skillvolution::project::repo_dir(&dir).unwrap_or(dir)
        }
        _ => cwd,
    })
}

/// The database at `--db`, or the default location.
pub(crate) fn db_path(db: &Option<PathBuf>) -> Result<PathBuf> {
    db.clone()
        .map(Ok)
        .unwrap_or_else(skillvolution::vault::default_database)
}

/// Opens the database at `--db`, or the default location (setup and every
/// command create it on first open, so there is no separate init step).
pub(crate) fn open(db: &Option<PathBuf>) -> Result<Vault> {
    let path = db_path(db)?;
    Vault::open(&path).with_context(|| format!("open {}", path.display()))
}

/// The hook payload the client wrote to stdin.
pub(crate) fn read_stdin() -> Result<String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("read hook input from stdin")?;
    Ok(input)
}
