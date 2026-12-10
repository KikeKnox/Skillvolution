//! The item vectors in the vault's `vectors` table. Only the daemon writes them. Every call
//! opens its own connection and drops it before returning, so an idle daemon holds no vault
//! file open.

use crate::protocol::{TEXT_VERSION, VAULT_SCHEMA_VERSION, item_texts};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, params};
use std::{collections::HashSet, path::Path, time::Duration};

/// `PRAGMA application_id` of a Skillvolution vault ("SKV1").
const APPLICATION_ID: i64 = 0x534B_5631;
const BATCH: usize = 16;

/// (id, version, slot): one text of one revision.
pub type Key = (String, i64, u8);

/// What `Store::vectors` found: per item with every slot present, in request order, the
/// vector of each slot. `missing` is set when some requested item was left out.
pub struct Lookup {
    pub found: Vec<(String, Vec<Vec<f32>>)>,
    pub missing: bool,
}

pub struct Store;

impl Store {
    pub fn vectors(vault: &Path, model: &str, items: &[(String, i64)]) -> Result<Lookup> {
        let conn = open(vault)?;
        let mut query = conn.prepare(
            "SELECT vector FROM vectors
             WHERE id = ?1 AND version = ?2 AND model = ?3 AND text_version = ?4
             ORDER BY slot",
        )?;
        let mut lookup = Lookup {
            found: Vec::new(),
            missing: false,
        };
        for (id, version) in items {
            let blobs = query
                .query_map(params![id, version, model, TEXT_VERSION], |row| {
                    row.get::<_, Vec<u8>>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            if blobs.len() == slot_count() {
                lookup
                    .found
                    .push((id.clone(), blobs.iter().map(|b| decode(b)).collect()));
            } else {
                lookup.missing = true;
            }
        }
        Ok(lookup)
    }

    /// The slots of the current published revisions (skills and agents) that have no row for
    /// `model`, with the text to embed for each.
    pub fn missing(vault: &Path, model: &str) -> Result<Vec<(Key, String)>> {
        let conn = open(vault)?;
        let mut have = conn.prepare(
            "SELECT id, version, slot FROM vectors WHERE model = ?1 AND text_version = ?2",
        )?;
        let have: HashSet<Key> = have
            .query_map(params![model, TEXT_VERSION], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;

        let mut items =
            conn.prepare("SELECT id, version, description, tags, content FROM current_skills")?;
        let rows = items.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut missing = Vec::new();
        for row in rows {
            let (id, version, description, tags, content) = row?;
            let tags: Vec<String> = tags.split_whitespace().map(str::to_owned).collect();
            for (slot, text) in item_texts(&description, &tags, &content)
                .into_iter()
                .enumerate()
            {
                let key = (id.clone(), version, slot as u8);
                if !have.contains(&key) {
                    missing.push((key, text));
                }
            }
        }
        Ok(missing)
    }

    pub fn write(vault: &Path, model: &str, rows: &[(Key, Vec<f32>)]) -> Result<()> {
        let mut conn = open(vault)?;
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO vectors (id, version, slot, model, text_version, dim, vector)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for ((id, version, slot), vector) in rows {
                insert.execute(params![
                    id,
                    version,
                    slot,
                    model,
                    TEXT_VERSION,
                    vector.len() as i64,
                    encode(vector)
                ])?;
            }
        }
        Ok(tx.commit()?)
    }

    /// Deletes the rows whose model or text version is not the current one.
    pub fn prune(vault: &Path, model: &str) -> Result<usize> {
        let conn = open(vault)?;
        Ok(conn.execute(
            "DELETE FROM vectors WHERE model != ?1 OR text_version != ?2",
            params![model, TEXT_VERSION],
        )?)
    }
}

/// Prunes stale rows, then embeds and stores every missing slot, `BATCH` texts at a time.
/// Returns how many vectors it wrote.
pub fn backfill(
    vault: &Path,
    model: &str,
    embed: impl Fn(&[&str]) -> Result<Vec<Vec<f32>>>,
) -> Result<usize> {
    Store::prune(vault, model)?;
    let missing = Store::missing(vault, model)?;
    for batch in missing.chunks(BATCH) {
        let texts: Vec<&str> = batch.iter().map(|(_, text)| text.as_str()).collect();
        let vectors = embed(&texts)?;
        ensure!(
            vectors.len() == batch.len(),
            "the embedder returned {} vectors for {} texts",
            vectors.len(),
            batch.len()
        );
        let rows: Vec<(Key, Vec<f32>)> = batch
            .iter()
            .map(|(key, _)| key.clone())
            .zip(vectors)
            .collect();
        Store::write(vault, model, &rows)?;
    }
    Ok(missing.len())
}

/// Opens an existing vault (never creates one) and refuses anything that is not a vault of
/// the schema this daemon was built for.
fn open(vault: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(vault, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| vault.display().to_string())?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let application_id: i64 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let user_version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if application_id != APPLICATION_ID {
        bail!(
            "{} is not a skillvolution vault (application_id {application_id:#x})",
            vault.display()
        );
    }
    if user_version != VAULT_SCHEMA_VERSION {
        bail!("vault schema {user_version}, this daemon expects {VAULT_SCHEMA_VERSION}");
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    Ok(conn)
}

fn slot_count() -> usize {
    item_texts("", &[], "").len()
}

fn encode(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn decode(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks.iter().map(|c| f32::from_le_bytes(*c)).collect()
}
