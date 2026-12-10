use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn item(id: &str, builtin: bool, description: &str, tags: &[&str]) -> Value {
    let content = format!(
        "## When to use\nBody for {id}\n## Procedure\n1. Apply it.\n## Pitfalls\n- None.\n## Verification\nRe-run.\n"
    );
    json!({
        "id": id, "version": 1, "kind": if builtin { "agent" } else { "skill" },
        "builtin": builtin, "description": description, "tags": tags,
        "content_sha256": format!("{:x}", Sha256::digest(&content)), "content": content,
    })
}

fn write_jsonl(path: &Path, rows: &[(&str, &str, &str)]) {
    let lines: Vec<String> = rows
        .iter()
        .map(|(qid, query, lang)| json!({"qid": qid, "query": query, "lang": lang}).to_string())
        .collect();
    fs::write(path, lines.join("\n")).unwrap();
}

fn data_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let items = [
        item(
            "docker-healthchecks",
            false,
            "Use when a docker compose service needs healthcheck and restart tuning",
            &["docker", "compose", "healthcheck"],
        ),
        item(
            "sqlite-migrations",
            false,
            "Use when changing a sqlite schema with versioned migrations",
            &["sqlite", "migrations", "schema"],
        ),
        item(
            "legacy-agent",
            true,
            "Snapshot item from before the built-ins were retired",
            &[],
        ),
    ];
    let path = |name: &str| dir.path().join(name);
    fs::write(path("items.json"), serde_json::to_string(&items).unwrap()).unwrap();
    fs::write(
        path("split.json"),
        json!({"seed": 1, "unseen": ["sqlite-migrations"], "clusters": []}).to_string(),
    )
    .unwrap();
    write_jsonl(
        &path("calibration.v1.jsonl"),
        &[
            ("c1", "docker compose healthcheck restart tuning", "en"),
            ("c2", "sqlite schema versioned migrations", "en"),
            ("c3", "recipe for a chocolate cake with frosting", "en"),
        ],
    );
    write_jsonl(
        &path("test.v1.jsonl"),
        &[
            ("t1", "tune docker compose healthcheck and restart", "en"),
            ("t2", "versioned sqlite schema migrations please", "en"),
            ("t3", "how to bake sourdough bread", "en"),
        ],
    );
    let gold = json!({
        "c1": {"gold": ["docker-healthchecks"], "disputed": []},
        "c2": {"gold": ["sqlite-migrations"], "disputed": []},
        "c3": {"gold": [], "disputed": []},
        "t1": {"gold": ["docker-healthchecks"], "disputed": []},
        "t2": {"gold": ["sqlite-migrations"], "disputed": []},
        "t3": {"gold": [], "disputed": []},
    });
    fs::write(path("gold.v1.json"), gold.to_string()).unwrap();
    dir
}

#[test]
fn baseline_reports_both_variants_and_writes_the_json() {
    let dir = data_dir();
    let output = Command::new(env!("CARGO_BIN_EXE_skillvolution-eval"))
        .args(["baseline", "--set", "test", "--data-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("Hook gate (test)"), "{stdout}");
    assert!(stdout.contains("BM25, cutoff"), "{stdout}");

    let saved: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("baseline.v1.json")).unwrap())
            .unwrap();
    assert_eq!(saved["set"], "test");
    // One seen and one unseen positive, one negative, none disputed or built-in.
    assert_eq!(saved["bm25"]["seen"]["n"], 1);
    assert_eq!(saved["bm25"]["unseen"]["n"], 1);
    assert_eq!(saved["bm25"]["negatives"]["n"], 1);
    assert_eq!(saved["bm25"]["disputed"], 0);
    // The query shares many words with its skill and none with the cake or bread.
    assert_eq!(saved["bm25"]["exact_all"], 1.0);
}
