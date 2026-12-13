use super::{Check, Fix, database::current_schema_conn};
use crate::setup::{self, ClaudeMcp, ClientKind, Scope};
use crate::vault::{self};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// One check per `ClientKind`, plus the list of clients found configured
/// (up to date or differing, as opposed to not installed or installed but
/// never configured) — what the legacy-install check below scopes itself to.
/// A client whose config can't even be read or parsed gets a failing check of
/// its own instead of aborting the whole report.
pub(super) fn client_checks(db: &Path) -> Result<(Vec<Check>, Vec<ClientKind>)> {
    let bin = std::path::absolute(std::env::current_exe().context("determine current executable")?)
        .context("resolve current executable path")?;
    let mut checks = Vec::new();
    let mut globally_configured = Vec::new();
    for kind in ClientKind::ALL {
        match client_check(kind, &bin, db) {
            Ok((client_checks, configured)) => {
                checks.extend(client_checks);
                if configured {
                    globally_configured.push(kind);
                }
            }
            Err(error) => checks.push(Check::fail(kind.display_name(), format!("{error:#}"))),
        }
    }
    Ok((checks, globally_configured))
}

/// The checks for one client, and whether it is configured (see `client_checks`).
fn client_check(kind: ClientKind, bin: &Path, db: &Path) -> Result<(Vec<Check>, bool)> {
    let display = kind.display_name();
    if !kind.detect() {
        return Ok((vec![Check::ok(display, "not installed")], false));
    }
    let mut checks = version_check(kind, db).into_iter().collect::<Vec<_>>();
    // The binary the client stays configured with when it still exists, else this
    // one (global setup's own default), so a fix never points at a missing binary.
    let mut bin = bin.to_owned();
    let mut changes = kind.changes(Scope::Global, &bin, db)?;
    if let Some(configured_bin) = setup::configured_bin(kind, &changes)
        && configured_bin != bin
    {
        changes = kind.changes(Scope::Global, &configured_bin, db)?;
        bin = configured_bin;
    }
    let mismatched = diff_changes(&changes)?;
    let configured = setup::is_configured(&changes);
    // Only a client that is already configured gets re-applied: configuring one
    // that is merely installed is the user's call. This one fix also covers the
    // outdated-skill and missing-binary checks below, which imply a mismatch.
    let reapply = configured && !mismatched.is_empty();
    if mismatched.is_empty() {
        checks.push(Check::ok(display, "configured, up to date"));
    } else if !configured {
        checks.push(Check::ok(display, "installed but not configured"));
    } else {
        let lacks_client = if setup::mcp_lacks_client(&changes) {
            format!(
                " (its MCP server is registered without `--client {}`)",
                kind.token()
            )
        } else {
            String::new()
        };
        checks.push(
            Check::warn(
                display,
                format!(
                    "differs from what `skillvolution setup --client {}` would write{lacks_client}: {}",
                    kind.token(),
                    mismatched.join(", ")
                ),
            )
            .with_fix(Some(Fix::Client {
                kind,
                bin: bin.clone(),
                changes: changes.clone(),
            })),
        );
    }

    for (name, content) in setup::SKILLS {
        if let Some(installed) = installed_skill_version(&changes, name)?
            && let Some(current) = setup::skill_marker_version(content, name)
            && installed < current
        {
            checks.push(Check::warn(
                format!("{display} skill"),
                format!(
                    "rerun setup to update the {name} skill (installed v{installed}, current v{current})"
                ),
            ));
        }
    }

    if let Some(missing) = setup::missing_configured_bin(kind, &changes) {
        checks.push(Check::fail(
            format!("{display} binary"),
            format!(
                "configured binary {} does not exist; rerun setup",
                missing.display()
            ),
        ));
    }

    // Skipped when not configured: a client the user never set up (or removed) has
    // no registration to complain about.
    if kind == ClientKind::ClaudeCode && configured {
        let problem = match setup::claude_mcp_registration()? {
            Some(ClaudeMcp::Missing) => {
                Some("`claude mcp get skillvolution` reports no registration; rerun setup")
            }
            Some(ClaudeMcp::Registered { lacks_client: true }) => Some(
                "registered without `--client claude-code` (from before v0.7.0); `doctor --fix` or setup re-registers it",
            ),
            Some(ClaudeMcp::Registered {
                lacks_client: false,
            }) => None,
            // Setup could not register it either without the CLI (it printed the
            // command instead), so an unchecked registration must not pass silently.
            None => {
                checks.push(Check::warn(
                    "Claude Code MCP registration",
                    "not checked: the claude CLI is not on PATH; rerun setup where it is, or register it with `claude mcp add-json --scope user` as setup printed",
                ));
                None
            }
        };
        if let Some(problem) = problem {
            // Re-applying the client already registers it, like setup does.
            checks.push(
                Check::warn("Claude Code MCP registration", problem)
                    .with_fix((!reapply).then(|| Fix::RegisterClaudeMcp(bin.clone()))),
            );
        }
    }
    Ok((checks, configured || mismatched.is_empty()))
}

/// The check of an installed client's version against the one setup stored and the last
/// one tested: warns when it moved to another version range since setup (another range
/// has other capabilities; `--fix` records any new version, warned or not) or is newer
/// than tested in the newest range. Detects with `<cli> --version`, as setup does; a client whose CLI
/// is missing is "not detected", not a failure, while one on PATH whose version cannot be
/// read (it failed, timed out or printed none) is a warning.
fn version_check(kind: ClientKind, db: &Path) -> Option<Check> {
    let name = format!("{} version", kind.display_name());
    let Some(version) = kind.detect_version() else {
        let on_path = kind
            .spec()
            .clis
            .iter()
            .find(|cli| setup::find_on_path(cli).is_some());
        return Some(match on_path {
            Some(cli) => Check::warn(
                name,
                format!(
                    "unreadable: `{cli} --version` failed, timed out or printed no version; \
                     assuming the latest known version"
                ),
            ),
            None => Check::ok(name, "not detected; assuming the latest known version"),
        });
    };
    let stored = current_schema_conn(db)
        .and_then(|conn| vault::stored_client_version(&conn, kind).ok())
        .map(|stored| stored.map(|stored| stored.version));
    let mut problems = Vec::new();
    let mut fix = None;
    match stored {
        Some(Some(saved)) if saved != version => {
            if !kind.same_range(saved, version) {
                problems.push(format!(
                    "changed since setup (was {saved}); `doctor --fix` records it, rerun setup to refresh the client's files"
                ));
            }
            fix = Some(Fix::RecordVersion { kind, version });
        }
        Some(None) => fix = Some(Fix::RecordVersion { kind, version }),
        _ => {}
    }
    if kind.is_unverified(version) {
        problems.push("newer than the last version tested with Skillvolution (unverified)".into());
    }
    let check = if problems.is_empty() {
        let note = match stored {
            Some(None) => " (not recorded yet)".to_owned(),
            Some(Some(saved)) if saved != version => {
                format!(" (setup recorded {saved}, same capabilities; `doctor --fix` records it)")
            }
            _ => String::new(),
        };
        Check::ok(name, format!("{version}{note}"))
    } else {
        Check::warn(name, format!("{version}: {}", problems.join("; ")))
    };
    Some(check.with_fix(fix))
}

/// Compares every `changes()` path against the file on disk. Returns the paths
/// that differ (missing or with different content) as display strings.
fn diff_changes(changes: &[(PathBuf, String)]) -> Result<Vec<String>> {
    let mut mismatched = Vec::new();
    for (path, expected) in changes {
        if read_optional(path)?.is_none_or(|actual| actual != expected.as_bytes()) {
            mismatched.push(path.display().to_string());
        }
    }
    Ok(mismatched)
}

/// The version embedded in the on-disk file of the managed skill `name` among
/// `changes`, if any.
fn installed_skill_version(changes: &[(PathBuf, String)], name: &str) -> Result<Option<u32>> {
    let Some((path, _)) = changes
        .iter()
        .find(|(path, _)| path.ends_with(Path::new("skills").join(name).join("SKILL.md")))
    else {
        return Ok(None);
    };
    let Some(actual) = read_optional(path)? else {
        return Ok(None);
    };
    Ok(setup::skill_marker_version(
        &String::from_utf8_lossy(&actual),
        name,
    ))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}
