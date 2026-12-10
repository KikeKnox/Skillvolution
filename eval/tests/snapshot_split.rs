use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use skillvolution::vault::{Proposal, Vault};
use skillvolution_eval::items::{Item, export_json};
use std::{path::Path, process::Command};

fn publish(vault: &mut Vault, id: &str, tags: &[&str], scope: Option<&str>) {
    let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
    let content = format!(
        "## When to use\nBody for {id}\n## Procedure\n1. Apply it.\n## Pitfalls\n- None.\n## Verification\nRe-run.\n"
    );
    let description = format!("Use when working with {id}");
    let proposal = Proposal {
        id,
        description: &description,
        tags: &tags,
        content: &content,
        evidence: "Observed / Tried / Result",
        expected_version: 0,
        scope,
        verdict: if scope.is_some() {
            "keep project"
        } else {
            "keep global"
        },
        verdict_reason: "Verified and reusable",
        replaces_proven: false,
    };
    vault.propose(&proposal).unwrap();
}

fn eval(args: &[&str]) {
    let status = Command::new(env!("CARGO_BIN_EXE_skillvolution-eval"))
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "eval {args:?} failed");
}

fn snapshot(db: &Path, out: &Path) -> Vec<Value> {
    eval(&[
        "snapshot",
        "--db",
        db.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap()
}

fn split(items: &Path, out: &Path) -> Value {
    eval(&[
        "split",
        "--items",
        items.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap()
}

fn ids(values: &Value) -> Vec<String> {
    values
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn snapshot_keeps_global_items_and_drops_project_and_deprecated() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    publish(&mut vault, "global-a", &["rust"], None);
    publish(&mut vault, "global-b", &["sqlite"], None);
    publish(&mut vault, "project-only", &["rust"], Some("my-project"));
    publish(&mut vault, "retired", &["rust"], None);
    vault.set_deprecated("retired", true).unwrap();
    drop(vault);

    let items = snapshot(&db, &dir.path().join("items.json"));

    let mut found: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    found.sort();
    assert_eq!(found, ["global-a", "global-b"]);
    assert!(items.iter().all(|i| i["builtin"] == false));
}

#[test]
fn snapshot_hashes_the_content() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    publish(&mut vault, "global-a", &["rust"], None);
    drop(vault);

    let items = snapshot(&db, &dir.path().join("items.json"));

    for item in &items {
        let expected = format!("{:x}", Sha256::digest(item["content"].as_str().unwrap()));
        assert_eq!(item["content_sha256"], expected.as_str());
    }
}

#[test]
fn exported_items_import_at_their_versions_with_their_texts() {
    let dir = tempfile::tempdir().unwrap();
    let item = |id: &str, version: i64, tags: &[&str]| {
        let content = format!("## When to use\nBody for {id}\n");
        json!({
            "id": id, "version": version, "kind": "skill", "builtin": false,
            "description": format!("Use when working with {id}"), "tags": tags,
            "content_sha256": format!("{:x}", Sha256::digest(&content)), "content": content,
        })
    };
    // alpha alone at version 3: no earlier revision is made up for it.
    let items = vec![item("alpha", 3, &["rust", "sqlite"]), item("beta", 1, &[])];
    let parsed: Vec<Item> = serde_json::from_value(Value::Array(items.clone())).unwrap();

    let db = dir.path().join("skills.db");
    Vault::open(&db)
        .unwrap()
        .import_json(&export_json(&parsed))
        .unwrap();

    assert_eq!(snapshot(&db, &dir.path().join("items.json")), items);
}

/// 20 skills in 4 clusters of 5; the clusters share no tag.
fn four_clusters(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    for cluster in 0..4 {
        for member in 0..5 {
            let id = format!("skill-{cluster}-{member}");
            let (a, b) = (format!("topic-{cluster}-a"), format!("topic-{cluster}-b"));
            publish(&mut vault, &id, &[&a, &b], None);
        }
    }
    drop(vault);
    snapshot(&db, &dir.join("items.json"));
    dir.join("items.json")
}

#[test]
fn split_holds_out_about_thirty_percent_by_whole_clusters() {
    let dir = tempfile::tempdir().unwrap();
    let items = four_clusters(dir.path());

    let result = split(&items, &dir.path().join("split.json"));

    assert_eq!(result["seed"], 20261208);
    let unseen = ids(&result["unseen"]);
    assert!([5, 10].contains(&unseen.len()), "unseen: {unseen:?}");
    for cluster in result["clusters"].as_array().unwrap() {
        let cluster = ids(cluster);
        let held_out = cluster.iter().filter(|id| unseen.contains(id)).count();
        assert!(
            held_out == 0 || held_out == cluster.len(),
            "split cluster {cluster:?}"
        );
    }
}

#[test]
fn split_is_deterministic_for_the_seed() {
    let dir = tempfile::tempdir().unwrap();
    let items = four_clusters(dir.path());

    split(&items, &dir.path().join("first.json"));
    split(&items, &dir.path().join("second.json"));

    assert_eq!(
        std::fs::read(dir.path().join("first.json")).unwrap(),
        std::fs::read(dir.path().join("second.json")).unwrap()
    );
}
