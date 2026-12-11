//! `skillvolution doctor`: health checks of the vault and of the client
//! configurations setup wrote. Read-only unless `--fix`: the checks open the
//! vault read-only (see `open_readonly`) and only compare client files against
//! what `setup` would write, via `ClientKind::changes`, which itself only reads.
//! With `--fix`, each check that carries a `Fix` is repaired through the same
//! machinery the rest of the CLI uses (`Vault::open` to migrate,
//! `Vault::rebuild_search_index`, setup's `write_all` and MCP registration),
//! then every check runs again.

mod agents;
mod clients;
mod database;
mod repair;
mod system1;

use crate::clients::Version;
use crate::setup::{self, Change, ClientKind};
use agents::{agent_checks, promotion_checks};
use anyhow::Result;
use clients::client_checks;
use database::vault_checks;
use repair::repair;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Serialize)]
struct Check {
    name: String,
    status: Status,
    detail: String,
    /// What `--fix` does about this check, if anything.
    #[serde(skip)]
    fix: Option<Fix>,
}

/// A repair `--fix` applies for one check.
enum Fix {
    /// Open the vault with `Vault::open`, which migrates an older schema.
    Migrate,
    RebuildSearchIndex,
    /// Re-apply global setup for a configured client: its files as computed by
    /// `ClientKind::changes` for `bin` (plus, for Claude Code, the MCP
    /// registration), exactly what `setup --client <kind>` writes.
    Client {
        kind: ClientKind,
        bin: PathBuf,
        changes: Vec<Change>,
    },
    RegisterClaudeMcp(PathBuf),
    /// Store the version the client reports now as the one setup saw.
    RecordVersion {
        kind: ClientKind,
        version: Version,
    },
    /// Install the current promotion candidates per user (`agent_session::promote`).
    PromoteAgents,
    /// Not auto-fixable; `--fix` prints this guidance instead.
    Manual(&'static str),
}

impl Check {
    fn new(status: Status, name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status,
            detail: detail.into(),
            fix: None,
        }
    }

    fn with_fix(mut self, fix: Option<Fix>) -> Self {
        self.fix = fix;
        self
    }

    fn ok(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(Status::Ok, name, detail)
    }

    fn warn(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(Status::Warn, name, detail)
    }

    fn fail(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(Status::Fail, name, detail)
    }
}

/// Runs every check against the database at `db`, printing a report (JSON when
/// `json`). With `fix`, first applies every available repair (one line each;
/// on stderr when `json`, so stdout stays a single JSON document) and then
/// checks again. Returns whether the final report is healthy (no failing
/// check; warnings are fine).
pub fn run(db: &Path, json: bool, fix: bool) -> Result<bool> {
    // Resolved exactly as setup resolves it, so the paths setup wrote into
    // client configs compare equal to what doctor recomputes.
    let db = &setup::absolutize(db)?;
    let mut checks = all_checks(db)?;
    if fix {
        for line in repair(db, &checks) {
            if json {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
        }
        checks = all_checks(db)?;
    }

    let healthy = checks.iter().all(|check| check.status != Status::Fail);
    if json {
        #[derive(Serialize)]
        struct Report<'a> {
            healthy: bool,
            checks: &'a [Check],
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&Report {
                healthy,
                checks: &checks
            })?
        );
    } else {
        for check in &checks {
            println!("[{}] {}: {}", check.status.tag(), check.name, check.detail);
        }
    }
    Ok(healthy)
}

fn all_checks(db: &Path) -> Result<Vec<Check>> {
    let mut checks = vault_checks(db)?;
    let (client_checks, globally_configured) = client_checks(db)?;
    checks.extend(client_checks);
    if let Some(detail) = setup::double_install_warning(&globally_configured) {
        checks.push(Check::warn("legacy install", detail));
    }
    if let Err(err) = crate::system1::waits() {
        checks.push(Check::warn(
            "system1 waits",
            format!("{err:#}; System 1 is off until fixed"),
        ));
    }
    checks.extend(system1::system1_check());
    checks.extend(agent_checks(db));
    checks.extend(promotion_checks(db));
    Ok(checks)
}
