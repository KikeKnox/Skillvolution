//! Tests for `Vault::purge`, `export_json`/`import_json`, and `backup`
//! (`src/vault/transfer.rs`), plus the corresponding CLI commands.

#[path = "support/mod.rs"]
mod support;

use skillvolution::vault::Vault;
use std::process::Output;
use support::Draft;

fn open() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(&dir.path().join("skills.db")).unwrap();
    (dir, vault)
}

/// Drops `exported_at` before comparing two export documents, since it's the
/// one field a re-export is never expected to reproduce.
fn without_exported_at(json: &str) -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
    value["exported_at"] = serde_json::Value::Null;
    value
}

// --- purge ---------------------------------------------------------------

#[test]
fn purge_unknown_skill_or_version_errors() {
    let (_dir, mut vault) = open();
    assert!(
        vault
            .purge("missing", None)
            .unwrap_err()
            .to_string()
            .contains("unknown skill: missing")
    );
    Draft::new("skill-known").propose(&mut vault);
    assert!(
        vault
            .purge("skill-known", Some(2))
            .unwrap_err()
            .to_string()
            .contains("unknown version: skill-known v2")
    );
}

#[test]
fn purge_single_version_leaves_earlier_versions_searchable() {
    let (_dir, mut vault) = open();
    Draft::new("skill-a").propose(&mut vault);
    Draft::new("skill-a")
        .content("uniquewordonlyinversiontwo")
        .expected_version(1)
        .propose(&mut vault);

    let report = vault.purge("skill-a", Some(2)).unwrap();
    assert_eq!(report.revisions, 1);
    assert_eq!(report.outcomes, 0);
    assert!(!report.skill_removed);

    let view = vault.get("skill-a", None, None).unwrap();
    assert_eq!(view.version, 1);
    assert!(vault.inspect("skill-a", 2).is_err());
    assert_eq!(
        vault
            .search("uniquewordonlyinversiontwo", None, 20, 0)
            .unwrap()
            .total,
        0
    );
}

#[test]
fn purge_whole_skill_removes_search_get_and_outcomes() {
    let (_dir, mut vault) = open();
    Draft::new("skill-b").propose(&mut vault);
    vault
        .record_outcome("skill-b", 1, "helped", "note", None)
        .unwrap();

    let report = vault.purge("skill-b", None).unwrap();
    assert!(report.skill_removed);
    assert_eq!(report.revisions, 1);
    assert_eq!(report.outcomes, 1);

    assert!(
        vault
            .get("skill-b", None, None)
            .unwrap_err()
            .to_string()
            .contains("no published skill skill-b")
    );
    assert!(
        vault
            .outcomes("skill-b")
            .unwrap_err()
            .to_string()
            .contains("unknown skill: skill-b")
    );
    assert_eq!(vault.search("skill-b", None, 20, 0).unwrap().total, 0);
}

/// Rows of `events`, `event_counts` and `event_totals` whose subject is `id`, by version.
fn telemetry_versions(dir: &std::path::Path, id: &str) -> Vec<(String, i64)> {
    let conn = rusqlite::Connection::open(dir.join("skills.db")).unwrap();
    let mut rows = Vec::new();
    for (table, version) in [
        ("events", "COALESCE(version, 0)"),
        ("event_counts", "version"),
        ("event_totals", "version"),
    ] {
        let mut statement = conn
            .prepare(&format!(
                "SELECT {version} FROM {table} WHERE subject = ?1 ORDER BY 1"
            ))
            .unwrap();
        let found = statement
            .query_map([id], |row| row.get::<_, i64>(0))
            .unwrap();
        rows.extend(found.map(|version| (table.to_owned(), version.unwrap())));
    }
    rows
}

#[test]
fn purge_removes_the_ids_telemetry_for_the_purged_versions_only() {
    let (dir, mut vault) = open();
    Draft::new("skill-t").propose(&mut vault);
    Draft::new("skill-t")
        .expected_version(1)
        .propose(&mut vault);
    Draft::new("skill-u").propose(&mut vault);
    let rows = |id| telemetry_versions(dir.path(), id);
    // Each event also lands in `event_counts` and `event_totals` through the trigger;
    // the one without a version belongs to the id as a whole.
    let conn = rusqlite::Connection::open(dir.path().join("skills.db")).unwrap();
    conn.execute_batch(
        "INSERT INTO events (kind, subject, version) VALUES
             ('load', 'skill-t', 1), ('load', 'skill-t', 2), ('load', 'skill-u', 1);
         INSERT INTO events (kind, subject) VALUES ('load', 'skill-t');",
    )
    .unwrap();
    drop(conn);
    assert_eq!(rows("skill-t").len(), 9);

    vault.purge("skill-t", Some(2)).unwrap();
    assert!(
        rows("skill-t").iter().all(|(_, version)| *version != 2),
        "{:?}",
        rows("skill-t")
    );
    assert_eq!(
        rows("skill-t").len(),
        6,
        "version 1 and the id-wide row stay"
    );

    vault.purge("skill-t", None).unwrap();
    assert!(rows("skill-t").is_empty(), "{:?}", rows("skill-t"));
    assert_eq!(rows("skill-u").len(), 3, "other ids are untouched");
}

#[test]
fn purge_deletes_loads_and_export_leaves_them_out() {
    let (_dir, mut vault) = open();
    Draft::new("skill-c").propose(&mut vault);
    vault.record_load("skill-c", 1, None).unwrap();
    Draft::new("skill-c")
        .expected_version(1)
        .propose(&mut vault);
    vault.record_load("skill-c", 2, Some("proja")).unwrap();

    let export = vault.export_json().unwrap();
    assert!(!export.contains("\"loads\""), "{export}");
    assert!(!export.contains("proja"), "{export}");

    vault.purge("skill-c", Some(2)).unwrap();
    let summary = &vault.outcome_summaries(false, false).unwrap()[0];
    assert_eq!((summary.version, summary.loaded), (1, 1));
    assert!(vault.purge("skill-c", None).unwrap().skill_removed);
}

#[test]
fn purge_and_vacuum_erase_the_purged_content_from_the_database_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let marker = "sentinelmarkerthatshouldbeerased987654321";
    {
        let mut vault = Vault::open(&db).unwrap();
        Draft::new("secret-skill")
            .content(marker)
            .propose(&mut vault);
        vault.purge("secret-skill", None).unwrap();
    }
    let bytes = std::fs::read(&db).unwrap();
    assert!(
        !contains(&bytes, marker.as_bytes()),
        "marker survived in the main file"
    );
    let wal_path = std::path::PathBuf::from(format!("{}-wal", db.display()));
    if wal_path.exists() {
        let wal_bytes = std::fs::read(&wal_path).unwrap();
        assert!(
            !contains(&wal_bytes, marker.as_bytes()),
            "marker survived in the WAL"
        );
    }
}

#[test]
fn purge_succeeds_uncompacted_while_another_connection_reads() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("busy-skill").propose(&mut vault);
    assert!(vault.purge("busy-skill", None).unwrap().compacted);
    Draft::new("busy-skill").propose(&mut vault);

    // An open read transaction elsewhere (an MCP server mid-query, say) keeps
    // the WAL from being truncated.
    let reader = rusqlite::Connection::open(&db).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let _: i64 = reader
        .query_row("SELECT COUNT(*) FROM skills", [], |row| row.get(0))
        .unwrap();

    let report = vault.purge("busy-skill", None).unwrap();
    assert!(report.skill_removed);
    assert!(!report.compacted);
    assert!(
        vault
            .get("busy-skill", None, None)
            .unwrap_err()
            .to_string()
            .contains("no published skill busy-skill")
    );
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn diff_handles_a_purged_base_revision() {
    let (_dir, mut vault) = open();
    Draft::new("skill-c").propose(&mut vault);
    Draft::new("skill-c")
        .content("second body")
        .expected_version(1)
        .propose(&mut vault);

    vault.purge("skill-c", Some(1)).unwrap();

    let diff = vault.diff("skill-c", 2).unwrap();
    assert!(diff.contains("purged"), "{diff}");
    assert!(vault.inspect("skill-c", 2).is_ok());
}

// --- export / import -------------------------------------------------------

#[test]
fn export_then_import_into_a_fresh_vault_reproduces_the_export() {
    let (_dir, mut source) = open();
    Draft::new("skill-d").propose(&mut source);
    Draft::new("skill-d")
        .content("v2 body")
        .expected_version(1)
        .propose(&mut source);
    source
        .record_outcome("skill-d", 1, "helped", "note", None)
        .unwrap();

    let exported = source.export_json().unwrap();

    let (_dir2, mut target) = open();
    let report = target.import_json(&exported).unwrap();
    assert_eq!(report.revisions_imported, 2);
    assert_eq!(report.revisions_skipped, 0);
    assert_eq!(report.outcomes_imported, 1);
    assert_eq!(report.outcomes_skipped, 0);

    let reexported = target.export_json().unwrap();
    assert_eq!(
        without_exported_at(&exported),
        without_exported_at(&reexported)
    );
}

#[test]
fn importing_the_same_document_twice_is_idempotent() {
    let (_dir, mut vault) = open();
    Draft::new("skill-e").propose(&mut vault);
    vault
        .record_outcome("skill-e", 1, "helped", "note", None)
        .unwrap();
    let exported = vault.export_json().unwrap();

    let (_dir2, mut target) = open();
    target.import_json(&exported).unwrap();
    let report = target.import_json(&exported).unwrap();
    assert_eq!(report.revisions_imported, 0);
    assert_eq!(report.revisions_skipped, 1);
    assert_eq!(report.outcomes_imported, 0);
    assert_eq!(report.outcomes_skipped, 1);
}

#[test]
fn imported_skills_are_searchable() {
    let (_dir, mut source) = open();
    Draft::new("skill-i")
        .content("uniquesearchterm")
        .propose(&mut source);
    let exported = source.export_json().unwrap();

    let (_dir2, mut target) = open();
    target.import_json(&exported).unwrap();
    assert_eq!(
        target
            .search("uniquesearchterm", None, 20, 0)
            .unwrap()
            .total,
        1
    );
}

#[test]
fn conflicting_revision_aborts_the_whole_import_with_no_partial_writes() {
    let (_dir, mut vault) = open();
    Draft::new("skill-f").propose(&mut vault);

    // skill-h is new and valid, listed first; skill-f's revision conflicts
    // with the one already in the vault. If the transaction rolled back
    // correctly, skill-h's insert (earlier in the same transaction) must not
    // have stuck either.
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": [
            {
                "id": "skill-h",
                "scope": null,
                "deprecated": false,
                "revisions": [{
                    "id": "skill-h", "version": 1,
                    "description": "Use when working with skill-h",
                    "tags": [],
                    "content": support::sectioned("Body for skill-h"),
                    "evidence": "Observed / Tried / Result",
                    "expected_version": 0,
                    "status": "published",
                    "created_at": "2024-01-01T00:00:00Z",
                    "reviewed_at": "2024-01-01T00:00:00Z",
                    "review_note": "keep global: reason"
                }],
                "outcomes": []
            },
            {
                "id": "skill-f",
                "scope": null,
                "deprecated": false,
                "revisions": [{
                    "id": "skill-f", "version": 1,
                    "description": "a different description entirely",
                    "tags": [],
                    "content": support::sectioned("different body"),
                    "evidence": "Observed / Tried / Result",
                    "expected_version": 0,
                    "status": "published",
                    "created_at": "2024-01-01T00:00:00Z",
                    "reviewed_at": "2024-01-01T00:00:00Z",
                    "review_note": "keep global: reason"
                }],
                "outcomes": []
            }
        ]
    });

    let error = vault
        .import_json(&document.to_string())
        .unwrap_err()
        .to_string();
    assert!(error.contains("skill-f"), "{error}");
    assert!(error.contains("v1"), "{error}");
    assert!(
        vault
            .get("skill-h", None, None)
            .unwrap_err()
            .to_string()
            .contains("no published skill skill-h")
    );
}

#[test]
fn import_refuses_a_revision_with_a_secret_shaped_value() {
    let (_dir, mut vault) = open();
    let secret_content = support::sectioned("key AKIAA1b2C3d4E5f6G7h8 appears here");
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": [{
            "id": "skill-j",
            "scope": null,
            "deprecated": false,
            "revisions": [{
                "id": "skill-j", "version": 1,
                "description": "Use when working with skill-j",
                "tags": [],
                "content": secret_content,
                "evidence": "Observed / Tried / Result",
                "expected_version": 0,
                "status": "published",
                "created_at": "2024-01-01T00:00:00Z",
                "reviewed_at": "2024-01-01T00:00:00Z",
                "review_note": "keep global: reason"
            }],
            "outcomes": []
        }]
    });

    let error = vault
        .import_json(&document.to_string())
        .unwrap_err()
        .to_string();
    assert!(error.contains("credentials"), "{error}");
    assert!(vault.get("skill-j", None, None).is_err());
}

#[test]
fn import_keeps_legacy_revisions_published_before_the_heading_rule() {
    let (_dir, mut vault) = open();
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": [{
            "id": "legacy-skill",
            "scope": null,
            "deprecated": false,
            "revisions": [{
                "id": "legacy-skill", "version": 1,
                "description": "Use when importing a legacy skill",
                "tags": [],
                "content": "Old-style body without the four required headings.",
                "evidence": "Observed / Tried / Result",
                "expected_version": 0,
                "status": "published",
                "created_at": "2024-01-01T00:00:00Z",
                "reviewed_at": "2024-01-01T00:00:00Z",
                "review_note": "keep global: reason"
            }],
            "outcomes": []
        }]
    });

    vault.import_json(&document.to_string()).unwrap();
    assert_eq!(vault.get("legacy-skill", None, None).unwrap().version, 1);
    assert_eq!(vault.search("legacy", None, 20, 0).unwrap().total, 1);
}

#[test]
fn import_maps_legacy_draft_and_rejected_revisions_to_superseded() {
    let (_dir, mut vault) = open();
    let revision = |version: i64, status: &str, note: Option<&str>| {
        serde_json::json!({
            "id": "skill", "version": version,
            "description": "Use when importing an old export",
            "tags": [],
            "content": support::sectioned("body"),
            "evidence": "Observed / Tried / Result",
            "expected_version": version - 1,
            "status": status,
            "created_at": "2024-01-01T00:00:00Z",
            "reviewed_at": null,
            "review_note": note
        })
    };
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": [{
            "id": "skill",
            "scope": null,
            "deprecated": false,
            "revisions": [
                revision(1, "published", Some("keep global: reason")),
                revision(2, "draft", None),
                revision(3, "rejected", Some("too vague")),
            ],
            "outcomes": []
        }]
    });

    let report = vault.import_json(&document.to_string()).unwrap();
    assert_eq!(report.revisions_imported, 3);
    let draft = vault.inspect("skill", 2).unwrap();
    assert_eq!(draft.status, "superseded");
    assert_eq!(draft.review_note.as_deref(), Some("legacy draft"));
    let rejected = vault.inspect("skill", 3).unwrap();
    assert_eq!(rejected.status, "superseded");
    assert_eq!(
        rejected.review_note.as_deref(),
        Some("legacy rejected: too vague")
    );
    assert_eq!(vault.get("skill", None, None).unwrap().version, 1);
}

#[test]
fn import_rejects_a_skill_that_exists_with_a_different_scope() {
    let (_dir, mut vault) = open();
    Draft::new("skill-k").scope("project-a").propose(&mut vault);
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 1,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": [{
            "id": "skill-k",
            "scope": "project-b",
            "deprecated": false,
            "revisions": [],
            "outcomes": []
        }]
    });
    let error = vault
        .import_json(&document.to_string())
        .unwrap_err()
        .to_string();
    assert!(error.contains("skill-k"), "{error}");
}

#[test]
fn import_rejects_revisions_or_outcomes_filed_under_another_skill() {
    let (_dir, mut vault) = open();
    Draft::new("victim").scope("project-a").propose(&mut vault);
    let revision = serde_json::json!({
        "id": "victim", "version": 2,
        "description": "Use when working with victim",
        "tags": [],
        "content": support::sectioned("smuggled body"),
        "evidence": "Observed / Tried / Result",
        "expected_version": 1,
        "status": "published",
        "created_at": "2024-01-01T00:00:00Z",
        "reviewed_at": "2024-01-01T00:00:00Z",
        "review_note": "keep global: reason"
    });
    let outcome = serde_json::json!({
        "id": "victim", "version": 1, "result": "failed", "note": "smuggled",
        "project": null, "created_at": "2024-01-01T00:00:00Z"
    });

    for (revisions, outcomes) in [(vec![revision], vec![]), (vec![], vec![outcome])] {
        let document = serde_json::json!({
            "format": "skillvolution-export",
            "version": 1,
            "exported_at": "2024-01-01T00:00:00Z",
            "skills": [{
                "id": "outer",
                "scope": null,
                "deprecated": false,
                "revisions": revisions,
                "outcomes": outcomes
            }]
        });
        let error = vault
            .import_json(&document.to_string())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("victim") && error.contains("outer"),
            "{error}"
        );
        assert!(vault.inspect("victim", 2).is_err());
        assert!(vault.outcomes("victim").unwrap().is_empty());
        assert!(vault.inspect("outer", 1).is_err());
    }
}

#[test]
fn import_rejects_an_unsupported_document_version() {
    let (_dir, mut vault) = open();
    let document = serde_json::json!({
        "format": "skillvolution-export",
        "version": 3,
        "exported_at": "2024-01-01T00:00:00Z",
        "skills": []
    });
    let error = vault
        .import_json(&document.to_string())
        .unwrap_err()
        .to_string();
    assert!(error.contains("unsupported export document"), "{error}");
}

#[test]
fn import_rejects_an_entry_whose_kind_differs_from_the_existing_one() {
    let (_dir, mut skills) = open();
    Draft::new("shared-id").propose(&mut skills);
    let (_agent_dir, mut agents) = open();
    Draft::new("shared-id").publish_agent(&mut agents);

    let skill_doc = skills.export_json().unwrap();
    let agent_doc = agents.export_json().unwrap();
    for (target, document, existing, incoming) in [
        (&mut skills, agent_doc, "a skill", "an agent"),
        (&mut agents, skill_doc, "an agent", "a skill"),
    ] {
        let before = without_exported_at(&target.export_json().unwrap());
        let error = target.import_json(&document).unwrap_err().to_string();
        assert!(
            error.contains(&format!("shared-id already exists as {existing};"))
                && error.contains(&format!("the import file has it as {incoming}")),
            "{error}"
        );
        assert_eq!(without_exported_at(&target.export_json().unwrap()), before);
    }
}

// --- backup ----------------------------------------------------------------

#[test]
fn backup_produces_an_openable_copy_with_the_same_content() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut source = Vault::open(&db).unwrap();
    Draft::new("skill-l").propose(&mut source);

    let backup_path = dir.path().join("backup.db");
    source.backup(&backup_path).unwrap();

    let backup = Vault::open(&backup_path).unwrap();
    assert_eq!(
        without_exported_at(&source.export_json().unwrap()),
        without_exported_at(&backup.export_json().unwrap())
    );

    let error = source.backup(&backup_path).unwrap_err().to_string();
    assert!(error.contains("already exists"), "{error}");
}

// --- CLI ---------------------------------------------------------------

fn run(db: &std::path::Path, args: &[&str]) -> Output {
    support::cli()
        .arg("--db")
        .arg(db)
        .args(args)
        .output()
        .unwrap()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn cli_purge_deletes_a_revision_and_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("cli-purge").propose(&mut vault);
    Draft::new("cli-purge")
        .content("second")
        .expected_version(1)
        .propose(&mut vault);
    drop(vault);

    let purged = run(&db, &["purge", "cli-purge", "--version", "1"]);
    assert_success(&purged);
    let stdout = String::from_utf8_lossy(&purged.stdout);
    assert!(
        stdout.contains("Purged cli-purge: 1 revision(s), 0 outcome(s)."),
        "{stdout}"
    );

    let vault = Vault::open(&db).unwrap();
    assert!(vault.inspect("cli-purge", 1).is_err());
    assert!(vault.inspect("cli-purge", 2).is_ok());
}

#[test]
fn cli_purge_warns_when_other_connections_keep_it_from_compacting() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("cli-busy").propose(&mut vault);
    drop(vault);
    let reader = rusqlite::Connection::open(&db).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let _: i64 = reader
        .query_row("SELECT COUNT(*) FROM skills", [], |row| row.get(0))
        .unwrap();

    let purged = run(&db, &["purge", "cli-busy"]);
    assert_success(&purged);
    let stderr = String::from_utf8_lossy(&purged.stderr);
    assert!(stderr.contains("could not be compacted"), "{stderr}");
}

#[test]
fn cli_export_then_import_roundtrips_through_files() {
    let dir = tempfile::tempdir().unwrap();
    let source_db = dir.path().join("source.db");
    let mut vault = Vault::open(&source_db).unwrap();
    Draft::new("cli-export").propose(&mut vault);
    drop(vault);

    let export_path = dir.path().join("export.json");
    let exported = run(
        &source_db,
        &["export", "--output", export_path.to_str().unwrap()],
    );
    assert_success(&exported);
    assert!(export_path.exists());

    let target_db = dir.path().join("target.db");
    let imported = run(&target_db, &["import", export_path.to_str().unwrap()]);
    assert_success(&imported);
    let report: serde_json::Value = serde_json::from_slice(&imported.stdout).unwrap();
    assert_eq!(report["revisions_imported"], 1);

    let target = Vault::open(&target_db).unwrap();
    assert!(target.get("cli-export", None, None).is_ok());
}

#[test]
fn import_refuses_reserved_agent_ids_but_not_skills_with_those_ids() {
    let (_dir, mut vault) = open();
    Draft::new("reviewer").publish_agent(&mut vault);
    Draft::new("explore").publish(&mut vault);
    let json = vault.export_json().unwrap();
    let (_other_dir, mut target) = open();
    for id in ["sv-reviewer", "plan"] {
        let renamed = json.replace("\"reviewer\"", &format!("\"{id}\""));
        let error = target.import_json(&renamed).unwrap_err().to_string();
        assert!(error.contains("reserved"), "{id}: {error}");
    }
    target.import_json(&json).unwrap();
}

#[test]
fn purge_refuses_a_skill_listed_by_an_agent_unless_forced() {
    let (_dir, mut vault) = open();
    Draft::new("used-skill").publish(&mut vault);
    let meta = skillvolution::vault::AgentMeta {
        role: "subagent".into(),
        tier: "mid".into(),
        effort: None,
        tools: None,
        skills: vec!["used-skill".into()],
    };
    let draft = Draft::new("user-agent").raw_content("## Output contract\nFindings.\n");
    vault.propose_agent(&draft.proposal(), &meta).unwrap();
    let error = vault.purge("used-skill", None).unwrap_err().to_string();
    assert!(
        error.contains("user-agent") && error.contains("--force"),
        "{error}"
    );
    assert!(
        vault
            .purge_forced("used-skill", None)
            .unwrap()
            .skill_removed
    );
}

#[test]
fn purge_version_checks_for_a_remaining_published_revision() {
    let (dir, mut vault) = open();
    Draft::new("used-skill").publish(&mut vault);
    Draft::new("used-skill")
        .expected_version(1)
        .propose(&mut vault);
    let meta = skillvolution::vault::AgentMeta {
        role: "subagent".into(),
        tier: "mid".into(),
        effort: None,
        tools: None,
        skills: vec!["used-skill".into()],
    };
    let draft = Draft::new("user-agent").raw_content("## Output contract\nFindings.\n");
    vault.propose_agent(&draft.proposal(), &meta).unwrap();
    // A legacy superseded v1 beside the published v2.
    rusqlite::Connection::open(dir.path().join("skills.db"))
        .unwrap()
        .execute(
            "UPDATE revisions SET status = 'superseded' WHERE id = 'used-skill' AND version = 1",
            [],
        )
        .unwrap();
    let error = vault.purge("used-skill", Some(2)).unwrap_err().to_string();
    assert!(error.contains("user-agent"), "{error}");
    vault.purge("used-skill", Some(1)).unwrap();
}

#[test]
fn import_rejects_agent_entries_with_bad_sections() {
    let (_dir, mut vault) = open();
    Draft::new("reviewer").publish_agent(&mut vault);
    let json = vault.export_json().unwrap();
    let broken = json.replace("## Output contract", "## Result");
    let (_other_dir, mut target) = open();
    let error = target.import_json(&broken).unwrap_err().to_string();
    assert!(error.contains("## Output contract"), "{error}");
    target.import_json(&json).unwrap();
}
