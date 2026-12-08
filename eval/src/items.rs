use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skillvolution::agents::{BUILTINS, builtin};
use std::{fs, path::Path};

#[derive(Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub version: i64,
    pub kind: String,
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
        builtin: bool,
        description: String,
        tags: Vec<String>,
        content: String,
    ) -> Self {
        let content_sha256 = format!("{:x}", Sha256::digest(&content));
        Self {
            id,
            version,
            kind,
            builtin,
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

/// Writes the vault's global, non-deprecated items plus the built-in agents to `out`.
/// Reads `db` with rusqlite in read-only mode: `Vault::open` would migrate it.
pub fn snapshot(db: &Path, out: &Path) -> Result<usize> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("open {} read-only", db.display()))?;
    let mut items = vault_items(&conn)?;
    items.extend(builtin_items());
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
                false,
                row.get(2)?,
                tags.split_whitespace().map(str::to_owned).collect(),
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}

fn builtin_items() -> Vec<Item> {
    BUILTINS
        .iter()
        .filter_map(|(id, _)| builtin(id))
        .map(|agent| {
            Item::new(
                agent.id,
                agent.version,
                "agent".into(),
                true,
                agent.description,
                Vec::new(),
                agent.content,
            )
        })
        .collect()
}
