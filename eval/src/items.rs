use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

#[derive(Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub version: i64,
    pub kind: String,
    /// Only in snapshots made before the built-in agents were retired.
    #[serde(default)]
    pub builtin: bool,
    pub description: String,
    pub tags: Vec<String>,
    pub content: String,
    pub content_sha256: String,
}

impl Item {
    fn new(
        id: String,
        version: i64,
        kind: String,
        description: String,
        tags: Vec<String>,
        content: String,
    ) -> Self {
        let content_sha256 = format!("{:x}", Sha256::digest(&content));
        Self {
            id,
            version,
            kind,
            builtin: false,
            description,
            tags,
            content,
            content_sha256,
        }
    }
}

pub fn load_items(path: &Path) -> Result<Vec<Item>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

/// `items` as a document `Vault::import_json` reads: one published revision per item, at the
/// item's version, with its texts as they are. Every item is imported as a skill: an agent
/// revision would need metadata a snapshot does not keep, and the texts are the same.
pub fn export_json(items: &[Item]) -> String {
    let skills: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "id": item.id,
                "scope": null,
                "deprecated": false,
                "revisions": [{
                    "id": item.id,
                    "version": item.version,
                    "description": item.description,
                    "tags": item.tags,
                    "content": item.content,
                    "evidence": "Imported from an evaluation snapshot",
                    "expected_version": item.version - 1,
                    "status": "published",
                    "created_at": EXPORTED_AT,
                    "reviewed_at": null,
                    "review_note": null,
                }],
                "outcomes": [],
            })
        })
        .collect();
    json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": EXPORTED_AT,
        "skills": skills,
    })
    .to_string()
}

/// A fixed date, so the same items always give the same document.
const EXPORTED_AT: &str = "2026-01-01T00:00:00Z";

/// Writes the vault's global, non-deprecated items to `out`.
/// Reads `db` with rusqlite in read-only mode: `Vault::open` would migrate it.
pub fn snapshot(db: &Path, out: &Path) -> Result<usize> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("open {} read-only", db.display()))?;
    let items = vault_items(&conn)?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, serde_json::to_string_pretty(&items)?)
        .with_context(|| format!("write {}", out.display()))?;
    Ok(items.len())
}

fn vault_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(
        "SELECT id, version, description, tags, content, kind FROM current_skills \
         WHERE scope IS NULL AND deprecated = 0 ORDER BY id",
    )?;
    let items = stmt
        .query_map([], |row| {
            let tags: String = row.get(3)?;
            Ok(Item::new(
                row.get(0)?,
                row.get(1)?,
                row.get(5)?,
                row.get(2)?,
                tags.split_whitespace().map(str::to_owned).collect(),
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}
