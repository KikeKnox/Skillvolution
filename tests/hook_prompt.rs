//! `hook prompt`: a fixed reminder that never reads the prompt. The same text for every
//! prompt, nothing recorded, nothing stored.

mod support;

use serde_json::Value;
use skillvolution::{hook::PROMPT_REMINDER, vault::Vault};
use std::{io::Write, path::Path, process::Stdio};
use support::{Draft, events};

fn prompt_hook(db: &Path, args: &[&str], input: &str) -> std::process::Output {
    let mut child = support::cli()
        .args(["--db", db.to_str().unwrap(), "hook", "prompt"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn db_with_skill(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("sqlite-busy-timeout")
        .description("Use when SQLite reports database is locked under concurrent writers")
        .publish(&mut vault);
    db
}

#[test]
fn every_client_with_a_prompt_hook_gets_the_fixed_reminder_under_its_event() {
    let dir = tempfile::tempdir().unwrap();
    let db = db_with_skill(dir.path());
    let prompt = r#"{"prompt": "sqlite database locked concurrent writers"}"#;
    for (client, event) in [
        ("claude-code", "UserPromptSubmit"),
        ("codex", "UserPromptSubmit"),
        ("gemini", "BeforeAgent"),
        ("devin", "UserPromptSubmit"),
        ("opencode", "UserPromptSubmit"),
    ] {
        let out = prompt_hook(&db, &["--client", client], prompt);
        assert!(out.status.success(), "{client}: {out:?}");
        let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            printed["hookSpecificOutput"]["hookEventName"], event,
            "{client}"
        );
        assert_eq!(
            printed["hookSpecificOutput"]["additionalContext"], PROMPT_REMINDER,
            "{client}"
        );
    }
}

#[test]
fn the_text_is_the_same_for_any_prompt_and_names_no_skill() {
    let dir = tempfile::tempdir().unwrap();
    let db = db_with_skill(dir.path());
    let first = prompt_hook(
        &db,
        &[],
        r#"{"prompt": "sqlite database locked concurrent writers"}"#,
    );
    for input in [
        r#"{"prompt": "arregla el bloqueo de la base de datos sqlite"}"#,
        r#"{"session_id": "s"}"#,
        "",
        "not json {",
    ] {
        let out = prompt_hook(&db, &["--project", "proj"], input);
        assert!(out.status.success(), "{input}: {out:?}");
        assert_eq!(out.stdout, first.stdout, "{input}");
    }
    assert!(!String::from_utf8_lossy(&first.stdout).contains("sqlite-busy-timeout"));
}

#[test]
fn nothing_about_the_prompt_is_recorded_or_stored() {
    let dir = tempfile::tempdir().unwrap();
    let db = db_with_skill(dir.path());
    let before = events(&db, None).len();
    let marker = "zebra-unique-marker-7431";
    let prompt = format!(r#"{{"session_id": "s-7", "prompt": "sqlite locked {marker}"}}"#);
    let out = prompt_hook(&db, &["--client", "codex", "--project", "proj"], &prompt);
    assert!(out.status.success());
    assert_eq!(events(&db, None).len(), before);
    assert!(events(&db, Some("suggest")).is_empty());
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(conn);
    let bytes = std::fs::read(&db).unwrap();
    assert!(!bytes.windows(marker.len()).any(|w| w == marker.as_bytes()));
}

#[test]
fn cursor_cannot_inject_prompt_context() {
    let dir = tempfile::tempdir().unwrap();
    let db = db_with_skill(dir.path());
    let out = prompt_hook(&db, &["--client", "cursor"], r#"{"prompt": "x"}"#);
    // Hooks fail open: exit 0, nothing on stdout, the error on stderr.
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("skillvolution hook: "));
}
