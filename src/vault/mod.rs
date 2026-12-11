mod agent;
mod client_model;
mod client_version;
mod events;
mod location;
mod outcomes;
mod porter;
mod promotion;
mod revisions;
mod schema;
mod search;
mod telemetry;
mod transfer;
mod validate;

pub use agent::{
    AGENT_SECTIONS, AgentMeta, EFFORTS, TIERS, TOOLS, agent_content_problems, agent_meta_problems,
    agent_section_problems, reserved_agent_id, skill_deprecated, skill_unavailable,
};
pub use client_model::{ClientModel, ModelSelector, implied_provider};
pub use client_version::{StoredVersion, stored_client_version};
pub use events::{Event, MAX_REASON_CHARS, error_class, scrub_text, search_query_for_event};
pub use location::{default_database, network_fs, warn_if_unsafe};
pub use outcomes::{OutcomeRecord, OutcomeSummary};
pub use promotion::{
    Candidate, Evaluation, PromotionSettings, PromotionStatus, UsageRow, evaluate, promotion_status,
};
pub use revisions::{Proposal, Revision, SkillView, kind_conflict};
pub(crate) use schema::{application_id, schema_version};
pub use search::{SearchPage, SkillMetadata, VocabStats};
pub use telemetry::{DEFAULT_SINCE, EventRecord, History, SubjectHistory, UsageReport};
pub use transfer::{ImportReport, PurgeReport};
pub use validate::{agent_problems, section_problems, skill_problems, validate_id};

use schema::migrate;
use validate::{
    join_tags, split_tags, validate_no_secrets, validate_sections, validate_single_line,
    validate_tags, validate_text,
};

use anyhow::{Result, ensure};
use rusqlite::{Connection, ErrorCode, OptionalExtension};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Hook state for sessions idle this long is dropped on open.
const HOOK_STATE_RETENTION_DAYS: i64 = 30;
/// Usage events older than this are dropped on open.
const EVENT_RETENTION_DAYS: i64 = 180;

pub struct Vault {
    conn: Connection,
}

impl Vault {
    /// The database file this vault opened, as SQLite resolved it; `None` when SQLite cannot
    /// give it as UTF-8.
    pub fn path(&self) -> Option<&Path> {
        self.conn.path().map(Path::new)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // Several processes can race to create the same not-yet-existing database.
        // busy_timeout doesn't cover this window (the WAL pragma and the first
        // migration transaction can still see SQLITE_BUSY/LOCKED here), so retry.
        retry_on_busy(|| {
            let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
            // WAL + NORMAL: fsync at checkpoints, not on every commit. A slow disk
            // otherwise stalls each commit past the busy timeout of other writers;
            // an OS crash or power loss may drop the last commits (never corrupts).
            // Only when WAL actually took effect: otherwise keep SQLite's default FULL.
            if mode.eq_ignore_ascii_case("wal") {
                conn.pragma_update(None, "synchronous", "NORMAL")?;
            }
            migrate(&conn)
        })?;
        let vault = Self { conn };
        vault.prune_hook_state(HOOK_STATE_RETENTION_DAYS)?;
        // Telemetry retention never blocks or fails an open.
        let _ = vault.prune_events(EVENT_RETENTION_DAYS);
        Ok(vault)
    }

    /// Deletes hook state for sessions not written in `older_than_days`. Reads
    /// first because it runs on every open and a DELETE takes the write lock
    /// even when nothing matches.
    pub fn prune_hook_state(&self, older_than_days: i64) -> Result<()> {
        let age = format!("-{older_than_days} days");
        let stale: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM hook_state
                    WHERE updated_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?1))
                 OR EXISTS (SELECT 1 FROM devin_hook_state
                    WHERE updated_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?1))",
            [&age],
            |row| row.get(0),
        )?;
        if !stale {
            return Ok(());
        }
        for table in ["hook_state", "devin_hook_state"] {
            self.conn.execute(
                &format!(
                    "DELETE FROM {table} WHERE updated_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?1)"
                ),
                [&age],
            )?;
        }
        Ok(())
    }

    pub fn transcript_offset(&self, session_id: &str) -> Result<u64> {
        let offset: Option<i64> = self
            .conn
            .query_row(
                "SELECT transcript_offset FROM hook_state WHERE session_id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(offset.unwrap_or(0).max(0) as u64)
    }

    pub fn set_transcript_offset(&self, session_id: &str, offset: u64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hook_state (session_id, transcript_offset) VALUES (?1, ?2)
             ON CONFLICT(session_id) DO UPDATE SET transcript_offset = excluded.transcript_offset",
            rusqlite::params![session_id, offset as i64],
        )?;
        Ok(())
    }

    // The Devin review flags say whether a session did work since its last stop
    // and whether a review tool ran after that work. Devin runs PostToolUse
    // hooks in parallel, so each update is a single statement: a separate read
    // and write would let concurrent hooks overwrite each other's flag.

    /// Marks work done: any earlier review no longer covers it.
    pub fn mark_devin_work(&self, session_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO devin_hook_state (session_id, worked, reviewed) VALUES (?1, 1, 0)
             ON CONFLICT(session_id) DO UPDATE SET worked = 1, reviewed = 0",
            [session_id],
        )?;
        Ok(())
    }

    pub fn mark_devin_review(&self, session_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO devin_hook_state (session_id, worked, reviewed) VALUES (?1, 0, 1)
             ON CONFLICT(session_id) DO UPDATE SET reviewed = 1",
            [session_id],
        )?;
        Ok(())
    }

    /// Returns the session's (worked, reviewed) flags and resets them, so the
    /// next stop only sees what happens after this one. Missing row means
    /// (false, false).
    pub fn take_devin_hook_state(&self, session_id: &str) -> Result<(bool, bool)> {
        let row: Option<(bool, bool)> = self
            .conn
            .query_row(
                "DELETE FROM devin_hook_state WHERE session_id = ?1 RETURNING worked, reviewed",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.unwrap_or((false, false)))
    }

    /// `take_devin_hook_state` without consuming the flags.
    pub fn peek_devin_hook_state(&self, session_id: &str) -> Result<(bool, bool)> {
        let row: Option<(bool, bool)> = self
            .conn
            .query_row(
                "SELECT worked, reviewed FROM devin_hook_state WHERE session_id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.unwrap_or((false, false)))
    }

    pub fn clear_devin_hook_state(&self, session_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM devin_hook_state WHERE session_id = ?1",
            [session_id],
        )?;
        Ok(())
    }

    pub fn set_deprecated(&self, id: &str, deprecated: bool) -> Result<()> {
        validate_id(id)?;
        let changed = self.conn.execute(
            "UPDATE skills SET deprecated = ?2 WHERE id = ?1",
            rusqlite::params![id, deprecated],
        )?;
        ensure!(changed == 1, "unknown skill: {id}");
        Ok(())
    }
}

/// Retries `f` while it fails with SQLITE_BUSY/SQLITE_LOCKED, up to a bounded
/// total wait; any other error (or a busy error past the deadline) is returned
/// immediately.
fn retry_on_busy<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut backoff = Duration::from_millis(5);
    loop {
        match f() {
            Err(err) if is_busy(&err) && Instant::now() < deadline => {
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_millis(200));
            }
            result => return result,
        }
    }
}

fn is_busy(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(inner, _))
            if matches!(inner.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}
