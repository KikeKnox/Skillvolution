//! `telemetry summary` / `telemetry events` and the MCP `usage_report` tool.

mod support;

use serde_json::{Value, json};
use std::{io::Write, path::Path, process::Stdio};
use support::{Draft, run, stderr, stdout};

/// A vault in `dir` with events and loads seeded directly (timestamps included).
fn seeded(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("v.db");
    let mut vault = skillvolution::vault::Vault::open(&db).unwrap();
    Draft::new("loaded-skill").publish(&mut vault);
    Draft::new("reported-skill").publish(&mut vault);
    drop(vault);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let ev = |at: &str, kind: &str, client: Option<&str>, subject: Option<&str>, data: Value| {
        conn.execute(
            "INSERT INTO events (at, kind, client, subject, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![at, kind, client, subject, data.to_string()],
        )
        .unwrap();
    };
    let recent = "2099-01-01T00:00:00Z";
    // Far-future rows are inside any window; the 2001 rows are outside every window.
    ev(
        recent,
        "search",
        None,
        None,
        json!({"query": "kubernetes", "total": 0, "ids": []}),
    );
    ev(
        recent,
        "search",
        None,
        None,
        json!({"query": "kubernetes", "total": 0, "ids": []}),
    );
    ev(
        recent,
        "search",
        None,
        None,
        json!({"query": null, "total": 0, "ids": []}),
    );
    ev(
        recent,
        "search",
        None,
        None,
        json!({"query": "cargo", "total": 2, "ids": ["a", "b"]}),
    );
    ev(
        "2001-01-01T00:00:00Z",
        "search",
        None,
        None,
        json!({"query": "old", "total": 0}),
    );
    ev(
        recent,
        "session_start",
        Some("claude-code"),
        None,
        json!({"catalog": 3}),
    );
    ev(
        recent,
        "delegation",
        Some("claude-code"),
        Some("Explore"),
        json!({"source": "other", "model": "sonnet"}),
    );
    ev(
        recent,
        "delegation",
        Some("claude-code"),
        Some("Explore"),
        json!({"source": "other", "model": null}),
    );
    ev(
        recent,
        "mcp_error",
        None,
        None,
        json!({"tool": "get_skill", "class": "rejected"}),
    );
    ev(
        recent,
        "hook_error",
        Some("codex"),
        None,
        json!({"hook": "prompt", "class": "io"}),
    );
    conn.execute(
        "INSERT INTO loads (id, version, project, created_at) VALUES
         ('loaded-skill', 1, 'p', '2099-01-01T00:00:00Z'),
         ('reported-skill', 1, 'p', '2099-01-01T00:00:00Z'),
         ('loaded-skill', 1, 'q', '2001-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO outcomes (id, version, result, note, project, created_at)
         VALUES ('reported-skill', 1, 'helped', 'ok', 'p', '2099-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    db
}

fn summary(db: &Path, since: &str) -> Value {
    let output = run(db, &["telemetry", "summary", "--since", since, "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    serde_json::from_str(&stdout(&output)).unwrap()
}

#[test]
fn the_summary_aggregates_searches_loads_usage_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    let report = summary(&db, "2090-01-01");

    assert_eq!(report["events"], 9);
    assert_eq!(report["searches"], 4);
    assert_eq!(report["searches_empty"], 3);
    assert_eq!(
        report["searches_without_results"],
        json!([{"name": "kubernetes", "count": 2}]),
        "dropped (null) queries are not listed; searches outside the window are excluded"
    );
    assert_eq!(
        report["loaded_without_report"],
        json!([{"id": "loaded-skill", "version": 1, "unreported": 1, "loaded": 1}]),
        "same rule as outcomes --unreported, limited to the window"
    );
    assert_eq!(
        report["usage"]["sessions_by_client"],
        json!([{"name": "claude-code", "count": 1}])
    );
    assert_eq!(
        report["usage"]["delegations_by_agent"],
        json!([{"name": "Explore", "count": 2}])
    );
    assert_eq!(
        report["usage"]["delegations_by_model"],
        json!([{"name": "sonnet", "count": 1}, {"name": "unknown", "count": 1}])
    );
    assert_eq!(report["errors"].as_array().unwrap().len(), 2);
    assert!(report["errors"].as_array().unwrap().contains(
        &json!({"kind": "mcp_error", "source": "get_skill", "class": "rejected", "count": 1})
    ));
}

#[test]
fn since_accepts_dates_and_day_counts_and_rejects_anything_else() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    // 36500 days back is before the 2001 rows, so they now count too.
    assert_eq!(summary(&db, "36500d")["searches"], 5);
    assert_eq!(summary(&db, "2000-01-01")["searches"], 5);
    // Default window is 30 days: the seeded far-future rows are in, the 2001 one is not.
    let output = run(&db, &["telemetry", "summary", "--json"]);
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["searches"], 4);
    for bad in ["yesterday", "30", "d", "2026-13-45", "-5d"] {
        let output = run(&db, &["telemetry", "summary", &format!("--since={bad}")]);
        assert!(!output.status.success(), "{bad}");
        assert!(
            stderr(&output).contains("invalid --since"),
            "{bad}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn the_readable_summary_is_concise_and_omits_empty_sections() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    let output = run(&db, &["telemetry", "summary", "--since", "2090-01-01"]);
    let text = stdout(&output);
    assert!(
        text.contains("Top queries without results:\n  kubernetes: 2"),
        "{text}"
    );
    assert!(text.contains("loaded-skill v1: 1 of 1 loads"), "{text}");
    assert!(text.contains("mcp_error get_skill rejected: 1"), "{text}");

    let empty = tempfile::tempdir().unwrap();
    let output = run(&empty.path().join("e.db"), &["telemetry", "summary"]);
    let text = stdout(&output);
    assert!(text.contains("Searches: 0, without results: 0"), "{text}");
    assert!(!text.contains("Errors"), "{text}");
}

#[test]
fn events_lists_newest_first_filtered_by_kind_since_and_limit() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    let list = |args: &[&str]| -> Vec<Value> {
        let mut full = vec!["telemetry", "events", "--json"];
        full.extend_from_slice(args);
        let output = run(&db, &full);
        assert!(output.status.success(), "{}", stderr(&output));
        serde_json::from_str(&stdout(&output)).unwrap()
    };
    let searches = list(&["--kind", "search"]);
    assert_eq!(searches.len(), 5);
    assert_eq!(
        searches.last().unwrap()["data"]["query"],
        "old",
        "oldest last"
    );
    assert_eq!(list(&["--kind", "search", "--since", "30d"]).len(), 4);
    assert_eq!(list(&["--limit", "3"]).len(), 3);
    let delegation = &list(&["--kind", "delegation"])[0];
    assert_eq!(delegation["subject"], "Explore");
    assert_eq!(delegation["client"], "claude-code");

    let text = stdout(&run(
        &db,
        &[
            "telemetry",
            "events",
            "--kind",
            "delegation",
            "--limit",
            "1",
        ],
    ));
    assert!(text.contains("delegation [claude-code] Explore"), "{text}");
}

#[test]
fn the_mcp_usage_report_matches_the_cli_summary_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    let before = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get::<_, i64>(0))
        .unwrap();
    let mut child = support::cli()
        .args(["--db", db.to_str().unwrap(), "serve", "--project", "proj"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, arguments) in [
        (1, json!({"since": "2090-01-01"})),
        (2, json!({"since": "soon"})),
        (3, json!({"x": 1})),
    ] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                   "params":{"name":"usage_report","arguments":arguments}})
        )
        .unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let report: Value =
        serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(report, summary(&db, "2090-01-01"));
    assert_eq!(replies[1]["result"]["isError"], true);
    assert_eq!(replies[2]["result"]["isError"], true);
    // Only the two failures are recorded (as mcp_error); the report itself logs nothing.
    let after = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert_eq!(after, before + 2);
}

#[test]
fn events_rejects_a_limit_below_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    for bad in ["0", "-3"] {
        let output = run(&db, &["telemetry", "events", &format!("--limit={bad}")]);
        assert!(!output.status.success(), "{bad}");
        assert!(
            stderr(&output).contains("must be at least 1"),
            "{bad}: {}",
            stderr(&output)
        );
    }
}

fn history(db: &Path, id: Option<&str>) -> Value {
    let mut args = vec!["telemetry", "history", "--json"];
    args.extend(id);
    let output = run(db, &args);
    assert!(output.status.success(), "{}", stderr(&output));
    serde_json::from_str(&stdout(&output)).unwrap()
}

/// `seeded` plus a use history for `loaded-skill`: two loads on two days in two projects,
/// one suggestion and one search hit.
fn seeded_with_uses(dir: &Path) -> std::path::PathBuf {
    let db = seeded(dir);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"INSERT INTO events (at, kind, client, project, subject, version) VALUES
             ('2001-01-01T00:00:00Z', 'load', 'claude-code', 'q', 'loaded-skill', 1),
             ('2099-01-02T00:00:00Z', 'load', 'opencode', 'p', 'loaded-skill', 1);
           INSERT INTO events (at, kind, client, project, data) VALUES
             ('2099-01-02T00:00:00Z', 'suggest', 'claude-code', 'p',
              '{"suggested":[{"id":"loaded-skill","version":1,"score":1.0}]}'),
             ('2099-01-02T00:00:00Z', 'search', NULL, 'p',
              '{"query":"x","total":1,"ids":["loaded-skill"]}');"#,
    )
    .unwrap();
    db
}

#[test]
fn lifetime_history_outlives_the_event_retention() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(dir.path());
    // Let the next open prune again: the 2001 search is past the retention.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("DELETE FROM vault_meta WHERE key = 'events_pruned_on'", [])
        .unwrap();
    let report = history(&db, None);
    let output = run(&db, &["telemetry", "events", "--kind", "search", "--json"]);
    let kept: Vec<Value> = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(kept.len(), 4, "the 2001 event itself was pruned");

    assert_eq!(report["first_at"], "2001-01-01T00:00:00Z");
    assert_eq!(report["last_at"], "2099-01-01T00:00:00Z");
    assert_eq!(
        report["events"], 10,
        "derived search_result rows are not events"
    );
    assert_eq!(report["searches"], 5);
    assert_eq!(report["searches_empty"], 4);
    assert_eq!(
        report["sessions_by_client"],
        json!([{"name": "claude-code", "count": 1}])
    );
    assert_eq!(
        report["delegations_by_agent"],
        json!([{"name": "Explore", "count": 2}])
    );
    assert_eq!(
        report["delegations_by_model"],
        json!([{"name": "sonnet", "count": 1}, {"name": "unknown", "count": 1}])
    );
    assert_eq!(
        report["errors"],
        json!([
            {"name": "hook_error prompt:io", "count": 1},
            {"name": "mcp_error get_skill:rejected", "count": 1}
        ])
    );
    // A second read after the pruning gives the same totals.
    assert_eq!(history(&db, None), report);
    // The all-time totals are the sum of the daily ones.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mismatches: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM event_totals t FULL JOIN (
                 SELECT kind, subject, version, detail, SUM(n) AS n FROM event_counts
                 GROUP BY 1, 2, 3, 4) d USING (kind, subject, version, detail)
             WHERE t.n IS NOT d.n",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(mismatches, 0);
}

#[test]
fn a_skills_history_has_its_dates_uses_and_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded_with_uses(dir.path());
    let skill = history(&db, Some("loaded-skill"));
    assert_eq!(skill["kind"], "skill");
    assert_eq!(skill["versions"].as_array().unwrap().len(), 1);
    assert_eq!(skill["versions"][0]["status"], "published");
    assert_eq!(skill["created_at"], skill["versions"][0]["created_at"]);
    assert_eq!(skill["uses"], 2);
    assert_eq!(skill["projects"], 2);
    assert_eq!(skill["first_used"], "2001-01-01T00:00:00Z");
    assert_eq!(skill["last_used"], "2099-01-02T00:00:00Z");
    assert_eq!(skill["versions"][0]["uses"], 2);
    assert_eq!(
        skill["counts"],
        json!([
            {"name": "load", "count": 2},
            {"name": "search_result", "count": 1},
            {"name": "suggested", "count": 1}
        ])
    );
    assert_eq!(
        skill["uses_by_client"],
        json!([{"name": "claude-code", "count": 1}, {"name": "opencode", "count": 1}])
    );
    assert_eq!(
        history(&db, Some("reported-skill"))["outcomes"],
        json!({"helped": 1, "failed": 0, "not_applicable": 0})
    );
    // A delegated agent that was never published still has a history.
    let agent = history(&db, Some("Explore"));
    assert_eq!(agent["kind"], Value::Null);
    assert_eq!(agent["uses"], 2);

    let text = stdout(&run(&db, &["telemetry", "history", "loaded-skill"]));
    assert!(text.contains("loaded-skill (skill)"), "{text}");
    assert!(
        text.contains("Uses: 2 in 2 projects, 2001-01-01T00:00:00Z to 2099-01-02T00:00:00Z"),
        "{text}"
    );
    for bad in ["nothing-here", "Not An Id"] {
        let output = run(&db, &["telemetry", "history", bad]);
        assert!(!output.status.success(), "{bad}");
    }
    let empty = tempfile::tempdir().unwrap();
    let output = run(&empty.path().join("e.db"), &["telemetry", "history"]);
    assert!(stdout(&output).contains("No usage recorded yet."));
}

#[test]
fn history_accepts_a_built_in_client_agent_name() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded_with_uses(dir.path());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO events (kind, client, subject, data) VALUES
                 ('delegation', 'claude-code', 'general-purpose', '{\"model\":\"sonnet\"}')",
            [],
        )
        .unwrap();
    let agent = history(&db, Some("general-purpose"));
    assert_eq!(agent["kind"], Value::Null);
    assert_eq!(agent["uses"], 1);
    let text = stdout(&run(&db, &["telemetry", "history", "general-purpose"]));
    assert!(text.contains("general-purpose"), "{text}");
    // Not something that could have been recorded: refused before the lookup.
    for bad in ["x".repeat(65), "tab\there".to_owned()] {
        let output = run(&db, &["telemetry", "history", &bad]);
        assert!(!output.status.success(), "{bad:?}");
        assert!(
            stderr(&output).contains("subject must be"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn the_mcp_usage_report_serves_the_lifetime_history() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded_with_uses(dir.path());
    // Before the server runs: its rejected call is recorded as an mcp_error.
    let (lifetime, skill) = (history(&db, None), history(&db, Some("loaded-skill")));
    let mut child = support::cli()
        .args(["--db", db.to_str().unwrap(), "serve", "--project", "proj"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, arguments) in [
        (1, json!({"history": true})),
        (2, json!({"id": "loaded-skill"})),
        (3, json!({"id": "Bad Id"})),
    ] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                   "params":{"name":"usage_report","arguments":arguments}})
        )
        .unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let text = |i: usize| -> Value {
        serde_json::from_str(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(text(0), lifetime);
    assert_eq!(text(1), skill);
    assert_eq!(replies[2]["result"]["isError"], true);
}
