//! The daemon's vault store, against vaults built with the main crate's publish API.

use anyhow::Result;
use skillvolution::vault::{Proposal, Vault};
use skillvolution_system1::{
    protocol::{TEXT_VERSION, item_texts},
    store::{Store, backfill},
};
use std::path::{Path, PathBuf};

const MODEL: &str = "org/model@rev";
const BODY: &str = "## When to use\n-\n## Procedure\n-\n## Pitfalls\n-\n## Verification\n-\n";

fn publish(vault: &mut Vault, id: &str, description: &str, tags: &[&str]) {
    let tags: Vec<String> = tags.iter().map(|t| (*t).to_owned()).collect();
    vault
        .propose(&Proposal {
            id,
            description,
            tags: &tags,
            content: BODY,
            evidence: "Observed / Tried / Result",
            expected_version: vault.published_version(id).unwrap(),
            scope: None,
            verdict: "keep global",
            verdict_reason: "test",
            replaces_proven: false,
        })
        .unwrap();
}

/// A vault with `alpha` (two versions) and `beta`, plus the directory that holds it.
fn vault_file() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    let mut vault = Vault::open(&path).unwrap();
    publish(&mut vault, "alpha", "first alpha", &["x", "y"]);
    publish(&mut vault, "alpha", "second alpha", &["x", "y"]);
    publish(&mut vault, "beta", "a beta", &["z"]);
    (dir, path)
}

/// Embeds each text as its length, so tests can tell the slots apart.
fn fake_embed(texts: &[&str]) -> Result<Vec<Vec<f32>>> {
    Ok(texts.iter().map(|t| vec![t.len() as f32, 0.5]).collect())
}

fn keys(path: &Path) -> Vec<(String, i64, u8)> {
    let mut keys: Vec<_> = Store::missing(path, MODEL)
        .unwrap()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    keys.sort();
    keys
}

#[test]
fn missing_lists_each_current_revision_slot_once() {
    let (_dir, path) = vault_file();
    let missing = Store::missing(&path, MODEL).unwrap();
    let mut got: Vec<_> = missing.iter().map(|(key, _)| key.clone()).collect();
    got.sort();
    let key = |id: &str, version, slot| (id.to_owned(), version, slot);
    assert_eq!(
        got,
        vec![
            key("alpha", 2, 0),
            key("alpha", 2, 1),
            key("beta", 1, 0),
            key("beta", 1, 1)
        ]
    );
    let expected = item_texts("second alpha", &["x".into(), "y".into()], BODY);
    let text = |slot: usize| {
        missing
            .iter()
            .find(|(k, _)| k.0 == "alpha" && k.2 as usize == slot)
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(text(0), expected[0]);
    assert_eq!(text(1), expected[1]);
}

#[test]
fn backfill_writes_rows_and_then_nothing_is_missing() {
    let (_dir, path) = vault_file();
    assert_eq!(backfill(&path, MODEL, fake_embed).unwrap(), 4);
    assert!(keys(&path).is_empty());
    assert_eq!(backfill(&path, MODEL, fake_embed).unwrap(), 0);
    assert!(keys(&path).is_empty());
}

#[test]
fn backfill_embeds_in_batches_of_16() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    let mut vault = Vault::open(&path).unwrap();
    for n in 0..9 {
        publish(&mut vault, &format!("item-{n}"), "an item", &["t"]);
    }
    let sizes = std::cell::RefCell::new(Vec::new());
    backfill(&path, MODEL, |texts| {
        sizes.borrow_mut().push(texts.len());
        fake_embed(texts)
    })
    .unwrap();
    assert_eq!(*sizes.borrow(), vec![16, 2]);
}

#[test]
fn prune_drops_rows_of_another_model_or_text_version() {
    let (_dir, path) = vault_file();
    backfill(&path, MODEL, fake_embed).unwrap();
    // `backfill` itself prunes, so the row of another model is written directly.
    Store::write(
        &path,
        "other@rev",
        &[(("alpha".to_owned(), 2, 0), vec![1.0])],
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE vectors SET text_version = ?1 WHERE id = 'beta' AND model = ?2",
        (TEXT_VERSION + 1, MODEL),
    )
    .unwrap();
    drop(conn);

    assert_eq!(Store::prune(&path, MODEL).unwrap(), 3);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM vectors", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 2);
    drop(conn);
    // beta's rows went with the stale text version, so beta is missing again.
    assert_eq!(keys(&path).len(), 2);
}

#[test]
fn a_vault_with_another_schema_version_is_refused() {
    let (_dir, path) = vault_file();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 999).unwrap();
    drop(conn);
    assert!(Store::missing(&path, MODEL).is_err());
    assert!(Store::vectors(&path, MODEL, &[]).is_err());
    assert!(Store::write(&path, MODEL, &[]).is_err());
    assert!(Store::prune(&path, MODEL).is_err());
    assert!(backfill(&path, MODEL, fake_embed).is_err());
}

#[test]
fn a_database_that_is_not_a_vault_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "application_id", 7).unwrap();
    conn.pragma_update(None, "user_version", 11).unwrap();
    drop(conn);
    assert!(Store::missing(&path, MODEL).is_err());
}

#[test]
fn an_absent_vault_is_not_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("none.db");
    assert!(Store::missing(&path, MODEL).is_err());
    assert!(!path.exists());
}

#[test]
fn an_idle_daemon_holds_no_vault_connection() {
    let (dir, path) = vault_file();
    backfill(&path, MODEL, fake_embed).unwrap();
    Store::vectors(&path, MODEL, &[("alpha".into(), 2)]).unwrap();
    // A held connection keeps the WAL open; closing the last one removes it.
    let wal = dir.path().join("vault.db-wal");
    assert!(!wal.exists() || std::fs::metadata(&wal).unwrap().len() == 0);
    std::fs::rename(&path, dir.path().join("moved.db")).unwrap();
}

#[test]
fn vectors_round_trip_as_little_endian_f32() {
    let (_dir, path) = vault_file();
    let rows = vec![
        (("alpha".to_owned(), 2, 0), vec![1.5f32, -2.0, 0.25]),
        (("alpha".to_owned(), 2, 1), vec![3.0f32, 4.0, 5.0]),
    ];
    Store::write(&path, MODEL, &rows).unwrap();

    let conn = rusqlite::Connection::open(&path).unwrap();
    let (dim, blob): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT dim, vector FROM vectors WHERE id = 'alpha' AND slot = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(dim, 3);
    assert_eq!(&blob[..4], &1.5f32.to_le_bytes());
    drop(conn);

    let lookup = Store::vectors(&path, MODEL, &[("alpha".into(), 2), ("beta".into(), 1)]).unwrap();
    assert_eq!(
        lookup.found,
        vec![(
            "alpha".to_owned(),
            vec![rows[0].1.clone(), rows[1].1.clone()]
        )]
    );
    assert!(lookup.missing);

    let complete = Store::vectors(&path, MODEL, &[("alpha".into(), 2)]).unwrap();
    assert!(!complete.missing);
}
