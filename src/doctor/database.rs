use super::{Check, Fix, Status};
use crate::vault::{self};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::{cmp::Ordering, path::Path};

/// Opens `db` read-only: doctor must never create or migrate it, unlike
/// `Vault::open`.
pub(super) fn open_readonly(db: &Path) -> Result<Connection> {
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("open {} read-only", db.display()))
}

pub(super) fn vault_checks(db: &Path) -> Result<Vec<Check>> {
    if !db.is_file() {
        let mut checks = vec![Check::warn(
            "vault: database",
            "will be created on first use",
        )];
        let backup = crate::relocate::backup_path(db);
        if backup.exists() {
            checks.push(Check::warn(
                "vault: relocated",
                format!(
                    "{} was relocated (old copy at {}); set `vault` in {} (or \
                     SKILLVOLUTION_DB, or pass --db) so CLI commands use the relocated vault",
                    db.display(),
                    backup.display(),
                    crate::config::config_path()?.display()
                ),
            ));
        }
        return Ok(checks);
    }
    let conn = open_readonly(db)?;
    let mut checks = Vec::new();

    let user_version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application_id: i64 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let current = vault::schema_version();
    // A vault from before the application id was stamped carries 0, same as
    // `Vault::open`'s own migration check.
    if application_id != vault::application_id() && application_id != 0 {
        checks.push(Check::fail(
            "vault: schema",
            format!("not a skillvolution database (application_id {application_id:#x})"),
        ));
        return Ok(checks);
    }
    // Repairs write to the vault, so none is offered for a database that fails
    // its integrity check.
    let quick_check: String = conn.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    let intact = quick_check == "ok";
    checks.push(match user_version.cmp(&current) {
        Ordering::Equal => Check::ok("vault: schema", format!("up to date (v{user_version})")),
        Ordering::Less => Check::warn(
            "vault: schema",
            format!("v{user_version}; will be upgraded to v{current} on next use"),
        )
        .with_fix(intact.then_some(Fix::Migrate)),
        Ordering::Greater => Check::fail(
            "vault: schema",
            format!(
                "v{user_version} is newer than this build supports (v{current}); upgrade skillvolution"
            ),
        ),
    });

    checks.push(if intact {
        Check::ok("vault: integrity", "PRAGMA quick_check: ok")
    } else {
        Check::fail("vault: integrity", quick_check).with_fix(Some(Fix::Manual(
            "not auto-fixable; restore a copy made with `skillvolution backup`, or \
             `skillvolution export` what is still readable and `import` it into a fresh vault",
        )))
    });

    // The search index and stats queries assume the current schema's tables
    // and columns, so they only run once the vault is actually at that
    // version; an older or newer vault is left to the schema check above.
    if user_version == current {
        let check = search_index_check(&conn)?;
        let rebuild = check.status == Status::Fail && intact;
        checks.push(check.with_fix(rebuild.then_some(Fix::RebuildSearchIndex)));
        checks.push(stats_check(&conn)?);
    }
    Ok(checks)
}

/// Every skill (not agent: agents are never indexed) with a published revision, by id. Deprecated skills included:
/// deprecating keeps the search row and `search` hides it at query time.
const INDEXABLE_SKILLS: &str = "SELECT s.id FROM skills s \
    WHERE s.kind = 'skill' \
    AND EXISTS (SELECT 1 FROM revisions r WHERE r.id = s.id AND r.status = 'published')";

/// Checks that `skills_fts` has exactly one row per indexable skill, addressed
/// by that skill's `fts_rowid`, and no orphan rows left over from a purge or a
/// bug.
fn search_index_check(conn: &Connection) -> Result<Check> {
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM ({INDEXABLE_SKILLS})"),
        [],
        |row| row.get(0),
    )?;
    let missing: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM skills s WHERE s.id IN ({INDEXABLE_SKILLS}) \
             AND (s.fts_rowid IS NULL OR NOT EXISTS (SELECT 1 FROM skills_fts f WHERE f.rowid = s.fts_rowid))"
        ),
        [],
        |row| row.get(0),
    )?;
    let orphaned: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM skills_fts f WHERE NOT EXISTS \
             (SELECT 1 FROM skills s WHERE s.fts_rowid = f.rowid AND s.id IN ({INDEXABLE_SKILLS}))"
        ),
        [],
        |row| row.get(0),
    )?;
    Ok(if missing == 0 && orphaned == 0 {
        Check::ok(
            "vault: search index",
            format!("{total} skill(s) indexed, no orphans"),
        )
    } else {
        Check::fail(
            "vault: search index",
            format!(
                "{missing} skill(s) missing from the index, {orphaned} orphaned row(s) (of {total} expected)"
            ),
        )
    })
}

fn stats_check(conn: &Connection) -> Result<Check> {
    let skills: i64 = conn.query_row("SELECT COUNT(*) FROM skills", [], |row| row.get(0))?;
    let published: i64 = conn.query_row(
        "SELECT COUNT(*) FROM revisions WHERE status = 'published'",
        [],
        |row| row.get(0),
    )?;
    let outcomes: i64 = conn.query_row("SELECT COUNT(*) FROM outcomes", [], |row| row.get(0))?;
    let deprecated: i64 = conn.query_row(
        "SELECT COUNT(*) FROM skills WHERE deprecated = 1",
        [],
        |row| row.get(0),
    )?;
    Ok(Check::ok(
        "vault: stats",
        format!(
            "{skills} skill(s), {published} published revision(s), {outcomes} outcome(s), {deprecated} deprecated"
        ),
    ))
}

/// A read-only connection to `db` when it exists and is at the current schema (never
/// `Vault::open`, which migrates).
pub(super) fn current_schema_conn(db: &Path) -> Option<Connection> {
    db.is_file()
        .then(|| open_readonly(db).ok())
        .flatten()
        .filter(|conn| {
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .is_ok_and(|v| v == vault::schema_version())
        })
}
