//! Whole-vault operations: hard deletion (`purge`), JSON export/import, and
//! online backups.

mod json;
mod purge;

use super::agent::{AgentMeta, agent_content_problems, parse_meta};
use super::{
    Vault, join_tags, revisions, split_tags, validate_id, validate_no_secrets,
    validate_single_line, validate_tags, validate_text,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

const EXPORT_FORMAT: &str = "skillvolution-export";
/// Skill-only exports stay version 1 (readable by older binaries); an export
/// containing any agent is version 2 so older binaries refuse it.
const EXPORT_VERSION: i64 = 1;
const EXPORT_VERSION_AGENTS: i64 = 2;

/// What `purge` removed.
#[derive(Debug, Serialize)]
pub struct PurgeReport {
    pub revisions: usize,
    pub outcomes: usize,
    /// True when the skill itself (no revisions left) was removed.
    pub skill_removed: bool,
    /// False when `VACUUM` or the WAL checkpoint could not finish (other
    /// connections still open), so freed content may linger on disk until a
    /// later purge compacts the file.
    pub compacted: bool,
    /// Agents (any project, deprecated or not) whose current revision lists the purged
    /// skill in `skills:`; only filled when the skill stops being published.
    pub agents_listing: Vec<String>,
    /// `[warning]` lines for an agent whose current revision changed because its
    /// version was purged and whose new current revision lists unavailable skills.
    pub agent_warnings: Vec<String>,
    /// True when a published version of the purged skill remains.
    pub still_published: bool,
}

/// What `import_json` merged into the vault.
#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub revisions_imported: usize,
    pub revisions_skipped: usize,
    pub outcomes_imported: usize,
    pub outcomes_skipped: usize,
    /// Agents that gained at least one revision; their generated files are not touched,
    /// but `agents sync` would now rewrite them.
    pub agents_imported: Vec<String>,
}

/// One revision, exactly as stored in the `revisions` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportRevision {
    id: String,
    version: i64,
    description: String,
    tags: Vec<String>,
    content: String,
    evidence: String,
    expected_version: i64,
    status: String,
    created_at: String,
    reviewed_at: Option<String>,
    review_note: Option<String>,
    /// An agent revision's metadata; absent for skills and in older exports.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "strict_meta"
    )]
    meta: Option<serde_json::Value>,
}

const META_KEYS: [&str; 5] = ["role", "tier", "effort", "tools", "skills"];

/// `AgentMeta` tolerates unknown keys when read from the vault (rows from a newer
/// version), but an import must not silently drop what it does not understand.
fn strict_meta<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<serde_json::Value>, D::Error> {
    use serde::de::Error;
    let Some(value) = Option::<serde_json::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    if let Some(map) = value.as_object()
        && let Some(key) = map.keys().find(|k| !META_KEYS.contains(&k.as_str()))
    {
        return Err(D::Error::custom(format!(
            "unknown agent meta key `{key}` (this version knows {}); the export comes from a newer skillvolution",
            META_KEYS.join(", ")
        )));
    }
    serde_json::from_value::<AgentMeta>(value.clone()).map_err(D::Error::custom)?;
    Ok(Some(value))
}

fn skill_kind() -> String {
    "skill".to_owned()
}

fn is_skill(kind: &str) -> bool {
    kind == "skill"
}

/// One outcome, exactly as stored in the `outcomes` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportOutcome {
    id: String,
    version: i64,
    result: String,
    note: String,
    project: Option<String>,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportSkill {
    id: String,
    scope: Option<String>,
    deprecated: bool,
    /// `skill` (left out, and the default for older exports) or `agent`.
    #[serde(default = "skill_kind", skip_serializing_if = "is_skill")]
    kind: String,
    revisions: Vec<ExportRevision>,
    outcomes: Vec<ExportOutcome>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ExportDocument {
    format: String,
    version: i64,
    exported_at: String,
    skills: Vec<ExportSkill>,
}

/// Repoints `id`'s search row at its current latest published revision, or
/// clears the row when none remains. Used after `purge` removes a revision
/// and after `import_json` merges new ones, mirroring the indexing `propose`
/// does for the revision it just published.
pub(super) fn refresh_fts(tx: &Connection, id: &str) -> Result<()> {
    // Agents are never indexed: they would skew the skills' bm25 statistics.
    let kind: Option<String> = tx
        .query_row("SELECT kind FROM skills WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?;
    if kind.as_deref() == Some("agent") {
        return revisions::clear_fts_row(tx, id);
    }
    let latest: Option<(String, String, String)> = tx
        .query_row(
            "SELECT description, tags, content FROM revisions
             WHERE id = ?1 AND status = 'published'
             ORDER BY version DESC LIMIT 1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    match latest {
        Some((description, tags, content)) => {
            revisions::replace_fts_row(tx, id, &description, &tags, &content)
        }
        None => revisions::clear_fts_row(tx, id),
    }
}

impl Vault {
    /// Writes a consistent copy of the live database to `dest` via
    /// `VACUUM INTO`, which snapshots the database (including any content
    /// still in the WAL) without needing exclusive access.
    pub fn backup(&self, dest: &Path) -> Result<()> {
        ensure!(!dest.exists(), "{} already exists", dest.display());
        if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let dest = dest
            .to_str()
            .context("destination path must be valid UTF-8")?;
        self.conn.execute("VACUUM INTO ?1", [dest])?;
        Ok(())
    }
}
