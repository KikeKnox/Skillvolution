#[path = "support/mod.rs"]
mod support;

use serde_json::{Value, json};
use skillvolution::vault::Vault;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Stdio},
};
use support::{Draft, git_repo};

/// A long-lived `skillvolution serve` subprocess, driven one JSON-RPC line at a time
/// so a test can interleave requests with out-of-process CLI writes.
struct McpServer {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl McpServer {
    /// Spawns with `--project` (if given) and, so runtime detection never sees
    /// this test binary's own working directory or environment, a cwd of
    /// `db`'s (git-free) temp directory and `CLAUDE_PROJECT_DIR` cleared.
    fn spawn(db: &Path, project: Option<&str>) -> Self {
        Self::spawn_in(db, project, db.parent().unwrap(), &[])
    }

    /// Spawns without `--project`, in `cwd`, with `env` applied after clearing
    /// `CLAUDE_PROJECT_DIR` — exercises runtime project detection.
    fn spawn_detecting(db: &Path, cwd: &Path, env: &[(&str, &str)]) -> Self {
        Self::spawn_in(db, None, cwd, env)
    }

    fn spawn_in(db: &Path, project: Option<&str>, cwd: &Path, env: &[(&str, &str)]) -> Self {
        let mut command = support::cli();
        command
            .args(["--db", db.to_str().unwrap(), "serve"])
            .env_remove("CLAUDE_PROJECT_DIR")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(project) = project {
            command.args(["--project", project]);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn skillvolution serve");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn request(&mut self, request: Value) -> Value {
        writeln!(self.stdin, "{request}").expect("write request");
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read response");
        assert!(!line.is_empty(), "server closed stdout unexpectedly");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad response {line:?}: {e}"))
    }

    fn initialize(&mut self, protocol_version: &str) -> Value {
        self.request(json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": protocol_version, "clientInfo": {"name": "test-client"}}
        }))
    }

    fn call(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        self.request(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        // The process reads a request loop off stdin with no explicit close message;
        // killing it is the simplest reliable teardown for a test double.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text_of(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    serde_json::from_str(text).expect("text content is JSON")
}

#[test]
fn initialize_negotiates_a_supported_protocol_version_or_falls_back_to_latest() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    for requested in ["2025-06-18", "2025-03-26", "2024-11-05"] {
        let mut server = McpServer::spawn(&db, None);
        let response = server.initialize(requested);
        assert_eq!(response["result"]["protocolVersion"], requested);
    }
    let mut server = McpServer::spawn(&db, None);
    let response = server.initialize("1999-01-01");
    assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn tools_list_exposes_the_four_tools() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let names: Vec<&str> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "search_skills",
            "get_skill",
            "report_skill_outcome",
            "publish_skill",
            "usage_report",
            "search_agents",
            "install_agent",
            "list_models",
            "publish_agent",
            "compare_candidate"
        ]
    );
}

#[test]
fn publish_skill_is_immediately_visible_to_the_same_running_server() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");

    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let content = support::sectioned("Run cargo test --all-targets before committing.");
    let publish = server.call(
        2,
        "publish_skill",
        json!({
            "id": "rust-tests",
            "description": "Use when running the Rust test suite",
            "content": content,
            "evidence": "Verified on commit abc123; tests caught two regressions.",
            "expected_version": 0,
            "verdict": "keep global",
            "verdict_reason": "Verified, reusable, and not obvious from the docs"
        }),
    );
    assert_eq!(publish["result"]["isError"], false);
    let body = text_of(&publish);
    assert_eq!(body["id"], "rust-tests");
    assert_eq!(body["version"], 1);
    assert_eq!(body["status"], "published");

    let search = server.call(4, "search_skills", json!({"query": "cargo"}));
    let search_body = text_of(&search);
    assert_eq!(search_body["total"], 1);
    assert_eq!(search_body["skills"][0]["id"], "rust-tests");
    assert!(
        !search_body["skills"][0]
            .as_object()
            .unwrap()
            .contains_key("content")
    );

    let get = server.call(5, "get_skill", json!({"id": "rust-tests"}));
    let get_body = text_of(&get);
    assert_eq!(get_body["content"], content.as_str());
    assert_eq!(get_body["version"], 1);
    // Loading a skill asks for its outcome report, naming this exact revision.
    let next = get_body["next"].as_str().unwrap();
    assert!(next.contains("Verification section"), "{next}");
    assert!(
        next.contains("call report_skill_outcome with id rust-tests and version 1"),
        "{next}"
    );
    assert!(next.contains("not_applicable"), "{next}");
}

#[test]
fn publish_skill_requires_the_evaluator_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.call(
        2,
        "publish_skill",
        json!({
            "id": "rust-tests",
            "description": "Use when running the Rust test suite",
            "content": support::sectioned("Run cargo test --all-targets before committing."),
            "evidence": "Verified on commit abc123.",
            "expected_version": 0
        }),
    );
    assert_eq!(response["result"]["isError"], true);
    let error = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(error.contains("verdict"), "{error}");
}

#[test]
fn project_filters_search_and_get_and_scope_project_requires_a_project_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");

    let mut proja_server = McpServer::spawn(&db, Some("proja"));
    proja_server.initialize("2025-06-18");
    let publish = proja_server.call(
        2,
        "publish_skill",
        json!({
            "id": "proj-only",
            "description": "Use when working on this repository",
            "content": support::sectioned("Body"),
            "evidence": "Evidence",
            "expected_version": 0,
            "scope": "project",
            "verdict": "keep project",
            "verdict_reason": "Only applies to this repository's layout"
        }),
    );
    assert_eq!(publish["result"]["isError"], false);

    let visible = proja_server.call(3, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(
        proja_server.call(4, "get_skill", json!({"id": "proj-only"}))["result"]["isError"],
        false
    );

    let mut projb_server = McpServer::spawn(&db, Some("projb"));
    projb_server.initialize("2025-06-18");
    assert_eq!(
        text_of(&projb_server.call(2, "search_skills", json!({})))["total"],
        0
    );
    assert_eq!(
        projb_server.call(3, "get_skill", json!({"id": "proj-only"}))["result"]["isError"],
        true
    );

    let mut global_server = McpServer::spawn(&db, None);
    global_server.initialize("2025-06-18");
    let scope_without_project = global_server.call(
        2,
        "publish_skill",
        json!({
            "id": "needs-project",
            "description": "Use when this needs a project key",
            "content": support::sectioned("Body"),
            "evidence": "Evidence",
            "expected_version": 0,
            "scope": "project",
            "verdict": "keep project",
            "verdict_reason": "Only applies to this repository's layout"
        }),
    );
    assert_eq!(scope_without_project["result"]["isError"], true);
}

#[test]
fn report_skill_outcome_records_it_for_a_visible_published_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    let published = Draft::new("skill").publish(&mut vault);
    drop(vault);

    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let outcome = server.call(
        2,
        "report_skill_outcome",
        json!({"id": "skill", "version": published, "result": "helped", "note": "worked well"}),
    );
    assert_eq!(outcome["result"]["isError"], false);
    assert_eq!(text_of(&outcome), json!({"recorded": true}));
    drop(server);

    let vault = Vault::open(&db).unwrap();
    let log = vault.outcomes("skill").unwrap();
    assert_eq!(log[0].note, "worked well");
}

#[test]
fn get_skill_refuses_agents_and_records_no_load() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("reviewer").publish_agent(&mut vault);
    drop(vault);

    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let get = server.call(2, "get_skill", json!({"id": "reviewer"}));
    assert_eq!(get["result"]["isError"], true);
    let text = get["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains(
            "reviewer is an agent, not a skill; delegate to it as a subagent instead \
             (the user installs it with `skillvolution agents add reviewer`)."
        ),
        "{text}"
    );
}

#[test]
fn publish_skill_refuses_an_id_that_is_an_agent_and_leaves_it_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("reviewer").publish_agent(&mut vault);
    let before = vault.inspect("reviewer", 1).unwrap();
    drop(vault);

    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let publish = server.call(
        2,
        "publish_skill",
        json!({
            "id": "reviewer",
            "description": "Use when reviewing",
            "content": support::sectioned("Overwrite attempt"),
            "evidence": "Observed / Tried / Result",
            "expected_version": 1,
            "verdict": "keep global",
            "verdict_reason": "Verified and reusable"
        }),
    );
    assert_eq!(publish["result"]["isError"], true);
    let text = publish["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("already exists as an agent"), "{text}");
    drop(server);

    let vault = Vault::open(&db).unwrap();
    assert_eq!(vault.latest_version("reviewer").unwrap(), 1);
    let after = vault.inspect("reviewer", 1).unwrap();
    assert_eq!(after.content, before.content);
    assert_eq!(after.description, before.description);
    assert!(vault.inspect("reviewer", 2).is_err());
}

#[test]
fn get_skill_records_one_load_per_project_and_day() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("skill").publish(&mut vault);
    Draft::new("mine").scope("proja").publish(&mut vault);
    drop(vault);

    let mut proja = McpServer::spawn(&db, Some("proja"));
    proja.initialize("2025-06-18");
    for id in 2..5 {
        let get = proja.call(id, "get_skill", json!({"id": "skill"}));
        assert_eq!(get["result"]["isError"], false);
    }
    let mut projb = McpServer::spawn(&db, Some("projb"));
    projb.initialize("2025-06-18");
    assert_eq!(
        projb.call(2, "get_skill", json!({"id": "skill"}))["result"]["isError"],
        false
    );
    // A failed load (invisible to this project) records nothing.
    assert_eq!(
        projb.call(3, "get_skill", json!({"id": "mine"}))["result"]["isError"],
        true
    );
    drop((proja, projb));

    let vault = Vault::open(&db).unwrap();
    let summaries = vault.outcome_summaries(false, false).unwrap();
    let loaded = |id: &str| summaries.iter().find(|s| s.id == id).unwrap().loaded;
    assert_eq!((loaded("skill"), loaded("mine")), (2, 0));
}

#[test]
fn get_skill_still_succeeds_when_its_load_cannot_be_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut vault = Vault::open(&db).unwrap();
    Draft::new("skill").publish(&mut vault);
    drop(vault);

    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TABLE loads;")
        .unwrap();
    let get = server.call(2, "get_skill", json!({"id": "skill"}));
    assert_eq!(get["result"]["isError"], false);
    assert_eq!(text_of(&get)["version"], 1);
}

#[test]
fn unknown_arguments_are_rejected_as_tool_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.call(2, "search_skills", json!({"query": "x", "bogus": true}));
    assert_eq!(response["result"]["isError"], true);
}

// --- malformed input on stdin -----------------------------------------------

#[test]
fn invalid_utf8_on_stdin_gets_a_parse_error_and_the_server_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);

    server.stdin.write_all(&[0xff, 0xfe, b'\n']).unwrap();
    server.stdin.flush().unwrap();
    let mut line = String::new();
    server.stdout.read_line(&mut line).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], -32700);
    assert_eq!(response["id"], Value::Null);

    // The server is still alive and answers a normal request afterwards.
    let init = server.initialize("2025-06-18");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn batch_requests_get_a_single_unsupported_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!([
        {"jsonrpc": "2.0", "id": 1, "method": "ping"},
        {"jsonrpc": "2.0", "id": 2, "method": "ping"}
    ]));
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["id"], Value::Null);
}

#[test]
fn a_response_shaped_message_without_method_is_ignored_silently() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);

    // Looks like a client's response to some earlier request of ours (has id
    // and result, no method) - must not get a reply.
    writeln!(
        server.stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 99, "result": {}})
    )
    .unwrap();
    server.stdin.flush().unwrap();

    // The next real request gets exactly the next line of output, proving
    // nothing was written for the response-shaped message above.
    let init = server.initialize("2025-06-18");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn a_malformed_notification_gets_no_reply() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);

    // No "jsonrpc" member, but also no id: a notification, which JSON-RPC
    // forbids answering even with an error.
    writeln!(
        server.stdin,
        "{}",
        json!({"method": "notifications/initialized"})
    )
    .unwrap();
    server.stdin.flush().unwrap();

    let init = server.initialize("2025-06-18");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn a_request_with_an_id_but_no_method_gets_invalid_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!({"jsonrpc": "2.0", "id": 7}));
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["id"], 7);
}

// --- runtime project detection (no --project flag) ------------------------

#[test]
fn serve_without_project_detects_the_git_root_and_scopes_by_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let repo_a = git_repo(dir.path(), "proja");
    let repo_b = git_repo(dir.path(), "projb");

    let mut vault = Vault::open(&db).unwrap();
    Draft::new("proj-only").scope("proja").publish(&mut vault);
    drop(vault);

    let mut server_a = McpServer::spawn_detecting(&db, &repo_a, &[]);
    server_a.initialize("2025-06-18");
    let visible = server_a.call(2, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(text_of(&visible)["skills"][0]["id"], "proj-only");

    let mut server_b = McpServer::spawn_detecting(&db, &repo_b, &[]);
    server_b.initialize("2025-06-18");
    assert_eq!(
        text_of(&server_b.call(2, "search_skills", json!({})))["total"],
        0
    );
}

#[test]
fn cwd_repo_beats_claude_project_dir() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let repo_a = git_repo(dir.path(), "proja");
    let repo_b = git_repo(dir.path(), "projb");

    let mut vault = Vault::open(&db).unwrap();
    Draft::new("proja-skill").scope("proja").publish(&mut vault);
    Draft::new("projb-skill").scope("projb").publish(&mut vault);
    drop(vault);

    // cwd is repo_b, a real repo; CLAUDE_PROJECT_DIR points elsewhere at
    // repo_a. cwd must win.
    let mut server = McpServer::spawn_detecting(
        &db,
        &repo_b,
        &[("CLAUDE_PROJECT_DIR", repo_a.to_str().unwrap())],
    );
    server.initialize("2025-06-18");
    let visible = server.call(2, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(text_of(&visible)["skills"][0]["id"], "projb-skill");
}

#[test]
fn claude_project_dir_used_when_cwd_is_not_a_repo() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let repo_a = git_repo(dir.path(), "proja");
    let outside = dir.path().join("no-git");
    fs::create_dir_all(&outside).unwrap();

    let mut vault = Vault::open(&db).unwrap();
    Draft::new("proj-only").scope("proja").publish(&mut vault);
    drop(vault);

    // cwd is not a repo, so CLAUDE_PROJECT_DIR is used as a fallback.
    let mut server = McpServer::spawn_detecting(
        &db,
        &outside,
        &[("CLAUDE_PROJECT_DIR", repo_a.to_str().unwrap())],
    );
    server.initialize("2025-06-18");
    let visible = server.call(2, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(text_of(&visible)["skills"][0]["id"], "proj-only");
}

#[test]
fn outside_a_git_repo_only_global_skills_are_visible() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let outside = dir.path().join("no-git");
    fs::create_dir_all(&outside).unwrap();

    let mut vault = Vault::open(&db).unwrap();
    Draft::new("global-skill").publish(&mut vault);
    Draft::new("proj-skill")
        .scope("someproj")
        .publish(&mut vault);
    drop(vault);

    let mut server = McpServer::spawn_detecting(&db, &outside, &[]);
    server.initialize("2025-06-18");
    let visible = server.call(2, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(text_of(&visible)["skills"][0]["id"], "global-skill");
}

#[test]
fn explicit_project_overrides_detection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    // repo's own name would detect as "proja"; --project asks for "override" instead.
    let repo_a = git_repo(dir.path(), "proja");

    let mut vault = Vault::open(&db).unwrap();
    Draft::new("proja-skill").scope("proja").publish(&mut vault);
    Draft::new("override-skill")
        .scope("override")
        .publish(&mut vault);
    drop(vault);

    let mut server = McpServer::spawn_in(&db, Some("override"), &repo_a, &[]);
    server.initialize("2025-06-18");
    let visible = server.call(2, "search_skills", json!({}));
    assert_eq!(text_of(&visible)["total"], 1);
    assert_eq!(text_of(&visible)["skills"][0]["id"], "override-skill");
}

// --- protocol hardening -----------------------------------------------------

#[test]
fn notification_without_id_gets_no_reply() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);

    writeln!(
        server.stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "ping"})
    )
    .unwrap();
    server.stdin.flush().unwrap();

    // The next line of output must be the reply to the following real
    // request, proving the notification above got none of its own.
    let init = server.initialize("2025-06-18");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn ping_replies_with_an_empty_result() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    assert_eq!(response["result"], json!({}));
}

#[test]
fn unknown_method_gets_method_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!({"jsonrpc": "2.0", "id": 1, "method": "bogus/method"}));
    assert_eq!(response["error"]["code"], -32601);
}

#[test]
fn unknown_tool_name_gets_invalid_params_not_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.call(2, "no_such_tool", json!({}));
    assert_eq!(response["error"]["code"], -32602);
    assert!(response.get("result").is_none());
}

#[test]
fn missing_tool_name_gets_invalid_params() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.request(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"arguments": {}}
    }));
    assert_eq!(response["error"]["code"], -32602);
}

#[test]
fn oversized_line_gets_invalid_request_and_the_server_keeps_serving() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);

    // One line well past the 4 MiB cap, with no newline until the very end.
    let huge = "a".repeat(5 * 1024 * 1024);
    server.stdin.write_all(huge.as_bytes()).unwrap();
    server.stdin.write_all(b"\n").unwrap();
    server.stdin.flush().unwrap();
    let mut line = String::new();
    server.stdout.read_line(&mut line).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["id"], Value::Null);

    // The oversized line's tail was drained, not left to desync framing: the
    // next request gets its own clean reply.
    let init = server.initialize("2025-06-18");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn missing_jsonrpc_field_gets_invalid_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!({"id": 1, "method": "ping"}));
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["id"], Value::Null);
}

#[test]
fn object_shaped_id_gets_invalid_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.request(json!({
        "jsonrpc": "2.0", "id": {"not": "a valid id"}, "method": "ping"
    }));
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["id"], Value::Null);
}

#[test]
fn tools_list_schemas_include_length_limits_patterns_and_annotations() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    server.initialize("2025-06-18");
    let response = server.request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let tools = response["result"]["tools"].as_array().unwrap();
    let by_name = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap()
            .clone()
    };
    const ID_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

    let search = by_name("search_skills");
    assert_eq!(
        search["inputSchema"]["properties"]["query"]["maxLength"],
        512
    );
    assert_eq!(search["annotations"]["readOnlyHint"], true);

    let get = by_name("get_skill");
    assert_eq!(get["inputSchema"]["properties"]["id"]["maxLength"], 64);
    assert_eq!(
        get["inputSchema"]["properties"]["id"]["pattern"],
        ID_PATTERN
    );
    assert_eq!(get["annotations"]["readOnlyHint"], true);

    let outcome = by_name("report_skill_outcome");
    assert_eq!(outcome["inputSchema"]["properties"]["id"]["maxLength"], 64);
    assert_eq!(
        outcome["inputSchema"]["properties"]["note"]["maxLength"],
        2048
    );
    assert_eq!(outcome["annotations"]["readOnlyHint"], false);
    assert_eq!(outcome["annotations"]["destructiveHint"], false);
    assert_eq!(outcome["annotations"]["idempotentHint"], true);

    let publish = by_name("publish_skill");
    let props = &publish["inputSchema"]["properties"];
    assert_eq!(props["id"]["maxLength"], 64);
    assert_eq!(props["id"]["pattern"], ID_PATTERN);
    assert_eq!(props["description"]["maxLength"], 280);
    assert_eq!(props["content"]["maxLength"], 65536);
    assert_eq!(props["evidence"]["maxLength"], 16384);
    assert_eq!(props["verdict_reason"]["maxLength"], 280);
    assert_eq!(props["tags"]["maxItems"], 8);
    assert_eq!(props["tags"]["items"]["maxLength"], 32);
    assert_eq!(props["tags"]["items"]["pattern"], ID_PATTERN);
    assert_eq!(publish["annotations"]["readOnlyHint"], false);
    assert_eq!(publish["annotations"]["destructiveHint"], false);
    assert_eq!(publish["annotations"]["idempotentHint"], false);
}

#[test]
fn initialize_result_includes_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("skills.db");
    let mut server = McpServer::spawn(&db, None);
    let response = server.initialize("2025-06-18");
    let instructions = response["result"]["instructions"]
        .as_str()
        .expect("instructions is a string");
    assert!(instructions.contains("search_skills"), "{instructions}");
    assert!(
        instructions.contains("report_skill_outcome"),
        "{instructions}"
    );
    assert!(instructions.contains("publish_skill"), "{instructions}");
    assert!(
        instructions.contains("follow the skill-acquisition skill"),
        "{instructions}"
    );
    assert!(instructions.contains("skill-evaluation"), "{instructions}");
    for agent_flow in [
        "search_agents",
        "install_agent",
        "list_models",
        "publish_agent",
        "agent-evaluation",
        "usage_report",
    ] {
        assert!(instructions.contains(agent_flow), "{instructions}");
    }
    assert!(
        instructions.contains("never load an agent's prompt"),
        "{instructions}"
    );
}
