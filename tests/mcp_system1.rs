//! `search_skills` and `search_agents` with System 1 enabled (fake scorer: the cosine of the
//! bags of words of the query and an item's text), and the lexical search when it is not.

#[path = "support/mod.rs"]
mod support;
mod system1_common;

use interprocess::local_socket::{GenericFilePath, ListenerOptions, prelude::*};
use serde_json::{Value, json};
use skillvolution::vault::{AgentMeta, Vault};
use skillvolution_system1::paths::socket_name;
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use support::{BODY, Draft};
use system1_common::Home;

/// A private HOME with a vault and, optionally, System 1 installed.
struct Setup {
    home: Home,
    db: PathBuf,
}

impl Setup {
    fn new(system1: bool) -> Setup {
        let home = Home::new();
        if system1 {
            home.install();
        }
        let db = home.path().join("vault.db");
        Setup { home, db }
    }

    fn skill(&self, id: &str, text: &str) {
        let mut vault = Vault::open(&self.db).unwrap();
        let draft = Draft::new(id).description(text).content(text);
        vault.propose(&draft.proposal()).unwrap();
    }

    /// A skill visible only from `project`.
    fn skill_in(&self, id: &str, text: &str, project: &str) {
        let mut vault = Vault::open(&self.db).unwrap();
        let draft = Draft::new(id)
            .description(text)
            .content(text)
            .scope(project);
        vault.propose(&draft.proposal()).unwrap();
    }

    /// An agent whose prompt is made of `text`, so that agents with other texts differ.
    fn agent_of(&self, id: &str, text: &str) {
        let mut vault = Vault::open(&self.db).unwrap();
        let meta = AgentMeta {
            role: "subagent".into(),
            tier: "mid".into(),
            effort: None,
            tools: Some(vec!["read".into()]),
            skills: vec![],
        };
        let draft = Draft::new(id)
            .description(text)
            .raw_content(&agent_body(text));
        vault.propose_agent(&draft.proposal(), &meta).unwrap();
    }

    fn agent(&self, id: &str, text: &str) {
        let mut vault = Vault::open(&self.db).unwrap();
        let meta = AgentMeta {
            role: "subagent".into(),
            tier: "mid".into(),
            effort: None,
            tools: Some(vec!["read".into()]),
            skills: vec![],
        };
        let draft = Draft::new(id).description(text).raw_content(BODY);
        vault.propose_agent(&draft.proposal(), &meta).unwrap();
    }

    fn serve(&self) -> Mcp {
        self.serve_with_model_loading_for(Duration::ZERO)
    }

    /// Starts the MCP server; a daemon it starts takes `loading` to become ready, as the real
    /// one does while it verifies and loads the model.
    fn serve_with_model_loading_for(&self, loading: Duration) -> Mcp {
        let mut command = self.home.skillvolution();
        command
            .env(
                "SKILLVOLUTION_SYSTEM1_FAKE_READY_MS",
                loading.as_millis().to_string(),
            )
            .arg("--db")
            .arg(&self.db)
            .args(["serve", "--project", "proj"])
            .current_dir(self.home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Mcp {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        mcp.request("initialize", json!({"protocolVersion": "2025-06-18"}));
        mcp
    }
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Mcp {
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "the MCP server exited");
        serde_json::from_str(&line).unwrap()
    }

    /// The JSON a tool call returned; panics if the call failed.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{text}");
        serde_json::from_str(text).unwrap()
    }

    /// The message of a tool call that failed; panics if it succeeded.
    fn refused(&mut self, tool: &str, arguments: Value) -> String {
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &response["result"];
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn tool(&mut self, name: &str) -> Value {
        let response = self.request("tools/list", json!({}));
        let tools = response["result"]["tools"].as_array().unwrap().clone();
        tools.into_iter().find(|t| t["name"] == name).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ids(page: &Value, key: &str) -> Vec<String> {
    page[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A setup whose skills score 1.0, 0.75, 0.5 and about 0.19 (just under the 0.200 threshold) for the
/// query `RUST_QUERY`: the first three have four words, of which 4, 3 and 2 are the query's; the last
/// has seven, of which 1 is.
fn setup_with_four_skills() -> Setup {
    let setup = Setup::new(true);
    setup.skill("full-match", "rust async runtime tokio");
    setup.skill("three-words", "rust async runtime web");
    setup.skill("two-words", "rust async web server");
    setup.skill("one-word", "rust cooking pasta bread oven flour yeast");
    setup
}

const RUST_QUERY: &str = "rust async runtime tokio";

#[test]
fn with_system1_the_tool_asks_for_a_description_and_allows_2000_chars() {
    let setup = Setup::new(true);
    let mut mcp = setup.serve();
    for name in ["search_skills", "search_agents"] {
        let tool = mcp.tool(name);
        assert!(
            tool["description"].as_str().unwrap().contains(
                "Describe what you are about to do in your next steps, with which technologies and which tools, in English even if the user writes another language"
            ),
            "{name}"
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["query"]["maxLength"],
            2000
        );
    }
}

#[test]
fn without_system1_the_tool_keeps_english_keywords_and_512_bytes() {
    let setup = Setup::new(false);
    let mut mcp = setup.serve();
    for name in ["search_skills", "search_agents"] {
        let tool = mcp.tool(name);
        let query = &tool["inputSchema"]["properties"]["query"];
        assert!(
            query["description"]
                .as_str()
                .unwrap()
                .contains("English keywords")
        );
        assert_eq!(tool["inputSchema"]["properties"]["query"]["maxLength"], 512);
    }
}

#[test]
fn without_system1_search_is_todays_lexical_search_with_an_engine() {
    let setup = Setup::new(false);
    setup.skill("one-word", "rust");
    setup.skill("other", "cooking pasta");
    let mut mcp = setup.serve();

    let page = mcp.call("search_skills", json!({"query": "rust"}));
    assert_eq!(ids(&page, "skills"), ["one-word"]);
    assert_eq!(page["engine"], "lexical");
    assert!(page["skills"][0].get("score").is_none());

    // No relevance gate: a single-word query that `relevant_skills` would refuse still matches.
    let listing = mcp.call("search_skills", json!({"query": ""}));
    assert_eq!(listing["total"], 2);
    assert_eq!(listing["engine"], "lexical");
}

#[test]
fn search_returns_only_items_at_or_above_the_threshold_sorted_with_score_and_engine() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();

    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(
        ids(&page, "skills"),
        ["full-match", "three-words", "two-words"]
    );
    assert_eq!(page["skills"][0]["score"], 1.0);
    assert_eq!(page["skills"][1]["score"], 0.75);
    // 0.5 clears the 0.200 threshold but would not clear 0.700.
    assert_eq!(page["skills"][2]["score"], 0.5);
    assert_eq!(page["total"], 3);
    assert_eq!(page["has_more"], false);
    assert_eq!(page["engine"], "system1");

    let second = mcp.call(
        "search_skills",
        json!({"query": RUST_QUERY, "limit": 1, "offset": 1}),
    );
    assert_eq!(ids(&second, "skills"), ["three-words"]);
    let first = mcp.call("search_skills", json!({"query": RUST_QUERY, "limit": 1}));
    assert_eq!(first["has_more"], true);
    assert_eq!(first["total"], 3);
}

#[test]
fn an_empty_query_lists_the_catalog() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();

    let page = mcp.call("search_skills", json!({"query": ""}));
    assert_eq!(page["total"], 4);
    assert_eq!(page["engine"], "lexical");
    assert!(page["skills"][0].get("score").is_none());
}

#[test]
fn the_search_event_omits_the_query_when_system1_answered() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    mcp.call("search_skills", json!({"query": RUST_QUERY}));

    let search = support::events(&setup.db, Some("search"));
    assert_eq!(search.len(), 1);
    assert_eq!(
        search[0].data,
        json!({"engine": "system1", "total": 3, "ids": ["full-match", "three-words", "two-words"]})
    );
}

/// SQLite gives no path that is not UTF-8, and the daemon names a vault by its path.
#[cfg(target_os = "linux")]
#[test]
fn a_vault_at_a_non_utf8_path_is_searched_lexically() {
    use std::os::unix::ffi::OsStrExt;
    let mut setup = Setup::new(true);
    setup.db = setup
        .home
        .path()
        .join(std::ffi::OsStr::from_bytes(b"vault-\xff.db"));
    setup.skill("full-match", RUST_QUERY);
    let mut mcp = setup.serve();

    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "lexical");
    assert_eq!(ids(&page, "skills"), ["full-match"]);
}

#[test]
fn the_fallback_event_omits_the_query_when_system1_was_enabled_at_start() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    setup
        .home
        .skillvolution()
        .args(["system1", "disable"])
        .status()
        .unwrap();

    let description = "rust async runtime tokio for the payroll of my client";
    let page = mcp.call("search_skills", json!({"query": description}));
    assert_eq!(page["engine"], "lexical");
    mcp.call("search_skills", json!({"query": ""}));

    let search = support::events(&setup.db, Some("search"));
    assert_eq!(search.len(), 2);
    for event in search {
        assert!(event.data.get("query").is_none(), "{}", event.data);
        assert_eq!(event.data["engine"], "lexical");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_request_after_the_daemon_was_killed_reconnects_and_still_uses_system1() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );

    let daemons = system1_common::daemons(&setup.home);
    assert_eq!(daemons.len(), 1, "{daemons:?}");
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .arg(daemons[0].0.to_string())
        .status()
        .unwrap();
    assert!(killed.success());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !system1_common::daemons(&setup.home).is_empty() {
        assert!(Instant::now() < deadline, "the daemon survived SIGKILL");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Killed, it could not remove its socket file: the next start must take it over.
    assert!(setup.home.system1_dir().join("system1.sock").exists());

    // The cached ready flag is stale and the first write fails: the request reconnects once,
    // starting the daemon again, and still answers from System 1.
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
    assert!(
        page["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("score").is_some())
    );
    assert_eq!(system1_common::daemons(&setup.home).len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_request_after_the_daemon_was_killed_waits_for_the_new_daemons_model() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve_with_model_loading_for(Duration::from_millis(800));
    std::thread::sleep(Duration::from_millis(1_000));
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );

    let daemons = system1_common::daemons(&setup.home);
    assert_eq!(daemons.len(), 1, "{daemons:?}");
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .arg(daemons[0].0.to_string())
        .status()
        .unwrap();
    assert!(killed.success());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !system1_common::daemons(&setup.home).is_empty() {
        assert!(Instant::now() < deadline, "the daemon survived SIGKILL");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Killed, it could not remove its socket file: the next start must take it over.
    assert!(setup.home.system1_dir().join("system1.sock").exists());

    // The new daemon needs 800 ms to load its model, as the real one needs about 1 s: the
    // request waits for it within its 2 s budget instead of answering lexically.
    // The cached ready flag is stale and the first write fails: the request reconnects once,
    // starting the daemon again, and still answers from System 1.
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
    assert!(
        page["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("score").is_some())
    );
    assert_eq!(system1_common::daemons(&setup.home).len(), 1);
}

#[test]
fn the_first_search_after_the_model_loaded_uses_system1() {
    // The server connects at start, while the daemon's model is still loading.
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve_with_model_loading_for(Duration::from_millis(1_000));
    std::thread::sleep(Duration::from_millis(1_500));

    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
}

#[test]
fn a_search_while_the_model_loads_is_lexical_and_keeps_the_daemon() {
    // Loading takes longer than the server's start (at most 2 s to connect) plus one search's
    // 2 s budget, so the first search cannot see the model ready however slow the start.
    let setup = setup_with_four_skills();
    let started = Instant::now();
    let mut mcp = setup.serve_with_model_loading_for(Duration::from_millis(5_000));

    let searched = Instant::now();
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "lexical");
    assert!(searched.elapsed() < Duration::from_millis(2_500));

    // Had the server dropped its connection, the daemon would have left after its 1 s grace
    // and the next search would start a new one, loading for another 5 s.
    std::thread::sleep(Duration::from_millis(6_000).saturating_sub(started.elapsed()));
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
}

#[test]
fn disabling_mid_session_falls_back_to_lexical() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );

    let status = setup
        .home
        .skillvolution()
        .args(["system1", "disable"])
        .status()
        .unwrap();
    assert!(status.success());
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "lexical");

    let status = setup
        .home
        .skillvolution()
        .args(["system1", "enable"])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );
}

#[test]
fn a_daemon_that_refuses_the_vault_falls_back_to_lexical_at_once() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );
    // A vault of a schema this daemon was not built for: it answers `Error`, not `NotReady`.
    let conn = rusqlite::Connection::open(&setup.db).unwrap();
    let schema: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    conn.pragma_update(None, "user_version", schema + 1)
        .unwrap();

    let started = Instant::now();
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "lexical");
    // Polling would take most of the 2 s budget.
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn search_agents_lists_only_scored_vault_agents() {
    let setup = Setup::new(true);
    setup.agent("reviewer", "rust async runtime tokio");
    let mut mcp = setup.serve();

    let page = mcp.call("search_agents", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
    assert_eq!(ids(&page, "agents"), ["reviewer"]);
    assert_eq!(page["agents"][0]["score"], 1.0);
}

#[test]
fn a_long_query_on_the_lexical_path_is_cut_at_a_char_boundary() {
    // System 1 is enabled but the daemon is not there to answer: a 600-byte query of
    // two-byte characters must not trip the 512-byte limit nor split a character.
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    setup
        .home
        .skillvolution()
        .args(["system1", "disable"])
        .status()
        .unwrap();

    let query = format!("rust async runtime {}", "é".repeat(300));
    let page = mcp.call("search_skills", json!({"query": query}));
    assert_eq!(page["engine"], "lexical");
    // The relevance gate applies: one keyword is too little to suggest a skill.
    assert_eq!(
        mcp.call("search_skills", json!({"query": "rust"}))["total"],
        0
    );
    let agents = mcp.call("search_agents", json!({"query": query}));
    assert_eq!(agents["engine"], "lexical");

    let too_long = "a".repeat(2001);
    let response = mcp.request(
        "tools/call",
        json!({"name": "search_skills", "arguments": {"query": too_long}}),
    );
    assert_eq!(response["result"]["isError"], true);
}

/// Plays the daemon on its socket, ready at once, and returns the `score` request lines it
/// received. Every item scores 1.0.
fn recording_daemon() -> mpsc::Receiver<String> {
    let socket = socket_name().unwrap();
    let name = socket.as_os_str().to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_sync().unwrap();
    let (sent, received) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let sent = sent.clone();
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                while stream.read_line(&mut line).is_ok_and(|read| read > 0) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let answer = if request.get("score").is_some() {
                        let _ = sent.send(line.clone());
                        let items = request["score"]["items"].as_array().unwrap();
                        let scores: Vec<_> = items.iter().map(|i| json!([i["id"], 1.0])).collect();
                        json!({"scores": {"scores": scores}})
                    } else {
                        json!({"welcome": {"version": skillvolution_system1::VERSION, "ready": true}})
                    };
                    writeln!(stream.get_mut(), "{answer}").unwrap();
                    line.clear();
                }
            });
        }
    });
    received
}

#[test]
fn search_skills_scores_from_the_vault_without_sending_texts() {
    let _turn = system1_common::lock_env();
    let setup = Setup::new(true);
    system1_common::enter(&setup.home);
    setup.skill("full-match", "rust async runtime tokio");
    let requests = recording_daemon();
    let mut mcp = setup.serve();

    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");

    let request: Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
    assert_eq!(
        request["score"]["items"],
        json!([{"id": "full-match", "version": 1}])
    );
    // Resolved: SQLite follows symbolic links, as macOS's /var to /private/var.
    let vault = Path::new(request["score"]["vault"].as_str().unwrap());
    assert_eq!(
        vault.canonicalize().unwrap(),
        setup.db.canonicalize().unwrap()
    );
    let items = request["score"]["items"].as_array().unwrap();
    assert!(
        items[0]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k == "id" || k == "version")
    );
    assert!(!request.to_string().contains("hash"), "{request}");
}

#[test]
fn a_search_right_after_publish_waits_for_the_backfill_and_scores() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    assert_eq!(
        mcp.call("search_skills", json!({"query": RUST_QUERY}))["engine"],
        "system1"
    );

    // No vector yet: the daemon answers NotReady and fills it in, and the search asks again.
    setup.skill("just-published", "rust async runtime tokio");
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
    assert_eq!(
        ids(&page, "skills"),
        ["full-match", "just-published", "three-words", "two-words"]
    );
}

// --- compare_candidate and the check at publish -------------------------------------

fn agent_body(text: &str) -> String {
    format!("## Role\n{text}\n## Output contract\nA list of findings.\n")
}

/// `compare_candidate` arguments for a skill whose description and body are `text`.
fn candidate(id: &str, text: &str) -> Value {
    json!({"id": id, "description": text, "content": support::sectioned(text)})
}

/// `publish_skill` arguments for a new skill made of `text`.
fn new_skill(id: &str, text: &str) -> Value {
    json!({
        "id": id, "description": text, "content": support::sectioned(text), "evidence": "e",
        "expected_version": 0, "verdict": "keep global", "verdict_reason": "r"
    })
}

fn new_agent(id: &str, text: &str) -> Value {
    json!({
        "id": id, "description": text, "tier": "mid", "tools": ["read"],
        "content": agent_body(text), "evidence": "e", "expected_version": 0,
        "verdict": "keep global", "verdict_reason": "r"
    })
}

fn match_ids(result: &Value) -> Vec<String> {
    ids(result, "matches")
}

#[test]
fn compare_lists_a_near_copy_and_not_an_unrelated_skill() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    setup.skill("pasta-recipe", "cooking pasta bread");
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("new-lesson", RUST_QUERY));
    assert_eq!(result["engine"], "system1");
    assert_eq!(match_ids(&result), ["rust-async"]);
    assert_eq!(result["matches"][0]["version"], 1);
    assert_eq!(result["matches"][0]["description"], RUST_QUERY);
    assert_eq!(result["matches"][0]["similarity"], 1.0);
    assert!(result.get("bodies").is_none());
}

#[test]
fn compare_lists_every_similar_skill_without_a_cap() {
    let setup = Setup::new(true);
    for n in 0..7 {
        setup.skill(&format!("copy-{n}"), RUST_QUERY);
    }
    setup.skill("pasta-recipe", "cooking pasta bread");
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("new-lesson", RUST_QUERY));
    assert_eq!(match_ids(&result).len(), 7);
}

#[test]
fn compare_always_lists_the_entry_with_the_candidates_own_id() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    setup.skill("own-id", "cooking pasta bread");
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("own-id", RUST_QUERY));
    assert_eq!(match_ids(&result), ["rust-async", "own-id"]);
    let own = result["matches"][1]["similarity"].as_f64().unwrap();
    assert!(own < 0.859, "{own}");
}

#[test]
fn compare_only_sees_what_the_project_can_see() {
    let setup = Setup::new(true);
    setup.skill_in("mine", RUST_QUERY, "proj");
    setup.skill_in("theirs", RUST_QUERY, "other");
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("new-lesson", RUST_QUERY));
    assert_eq!(match_ids(&result), ["mine"]);
    let refused = mcp.refused(
        "compare_candidate",
        json!({"id": "x", "description": "d", "content": "c", "bodies": ["theirs"]}),
    );
    assert!(refused.contains("theirs"), "{refused}");
}

#[test]
fn compare_lists_agents_for_kind_agent_only() {
    let setup = Setup::new(true);
    setup.agent_of("reviewer-one", "reviews rust diffs for races");
    setup.agent_of("writer-one", "drafts changelog entries");
    setup.skill("skill-one", "reviews rust diffs for races");
    let mut mcp = setup.serve();

    let mut args = new_agent("reviewer-two", "reviews rust diffs for races");
    args["kind"] = json!("agent");
    args["content"] = json!(agent_body("reviews rust diffs for races"));
    args.as_object_mut()
        .unwrap()
        .retain(|key, _| ["kind", "id", "description", "content"].contains(&key.as_str()));
    let result = mcp.call("compare_candidate", args);
    assert_eq!(result["engine"], "system1");
    assert_eq!(match_ids(&result), ["reviewer-one"]);
}

#[test]
fn compare_is_lexical_without_system1() {
    let setup = Setup::new(false);
    setup.skill("tokio-runtime", "rust async runtime tokio executor");
    setup.skill("pasta-recipe", "cooking pasta bread");
    let mut mcp = setup.serve();

    let text = "rust async runtime tokio executor";
    let result = mcp.call("compare_candidate", candidate("new-lesson", text));
    assert_eq!(result["engine"], "lexical");
    assert_eq!(match_ids(&result), ["tokio-runtime"]);
    assert!(result["matches"][0].get("similarity").is_none());
}

#[test]
fn compare_lists_the_own_id_lexically_too() {
    let setup = Setup::new(false);
    setup.skill("pasta-recipe", "cooking pasta bread");
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("pasta-recipe", RUST_QUERY));
    assert_eq!(result["engine"], "lexical");
    assert_eq!(match_ids(&result), ["pasta-recipe"]);
}

#[cfg(target_os = "linux")]
#[test]
fn compare_is_lexical_when_the_vault_path_is_unusable() {
    use std::os::unix::ffi::OsStrExt;
    let mut setup = Setup::new(true);
    setup.db = setup
        .home
        .path()
        .join(std::ffi::OsStr::from_bytes(b"vault-\xff.db"));
    let text = "rust async runtime tokio executor";
    setup.skill("tokio-runtime", text);
    let mut mcp = setup.serve();

    let result = mcp.call("compare_candidate", candidate("new-lesson", text));
    assert_eq!(result["engine"], "lexical");
    assert_eq!(match_ids(&result), ["tokio-runtime"]);
}

#[test]
fn bodies_return_the_text_and_what_the_candidate_would_lose() {
    let setup = Setup::new(true);
    let existing = "Run `cargo test --locked` then `cargo fmt`.\n```sh\ncargo clippy\n```";
    let mut vault = Vault::open(&setup.db).unwrap();
    let draft = Draft::new("rust-async")
        .description("Use when running cargo")
        .content(existing);
    vault.propose(&draft.proposal()).unwrap();
    drop(vault);
    let mut mcp = setup.serve();

    let mut args = candidate("new-lesson", "Run `cargo test --locked` only");
    args["bodies"] = json!(["rust-async"]);
    let result = mcp.call("compare_candidate", args);
    let body = &result["bodies"][0];
    assert_eq!(body["id"], "rust-async");
    assert_eq!(body["version"], 1);
    assert!(body["content"].as_str().unwrap().contains("cargo clippy"));
    assert_eq!(body["missing"], json!(["cargo fmt", "cargo clippy"]));

    assert!(support::events(&setup.db, Some("load")).is_empty());
    let conn = rusqlite::Connection::open(&setup.db).unwrap();
    let loads: i64 = conn
        .query_row("SELECT COUNT(*) FROM loads", [], |row| row.get(0))
        .unwrap();
    assert_eq!(loads, 0);
}

#[test]
fn bodies_refuse_agents_and_unknown_ids() {
    let setup = Setup::new(true);
    setup.agent_of("reviewer-one", "reviews rust diffs");
    let mut mcp = setup.serve();

    for id in ["reviewer-one", "no-such-skill"] {
        let mut args = candidate("new-lesson", RUST_QUERY);
        args["bodies"] = json!([id]);
        let refused = mcp.refused("compare_candidate", args);
        assert!(refused.contains(id), "{refused}");
    }
    // An agent's prompt is not in any answer.
    let mut args = candidate("new-lesson", RUST_QUERY);
    args["bodies"] = json!(["reviewer-one"]);
    assert!(
        !mcp.refused("compare_candidate", args)
            .contains("Output contract")
    );
}

#[test]
fn compare_is_read_only_and_its_event_holds_nothing_of_the_candidate() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    let mut mcp = setup.serve();
    assert_eq!(
        mcp.tool("compare_candidate")["annotations"]["readOnlyHint"],
        true
    );

    let marker = "zebramarker7731";
    let text = format!("{RUST_QUERY} {marker}");
    mcp.call("compare_candidate", candidate(marker, &text));
    mcp.call("compare_candidate", candidate("other-id", RUST_QUERY));

    let events = support::events(&setup.db, Some("compare"));
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1].data,
        json!({"engine": "system1", "kind": "skill", "ids": ["rust-async"]})
    );
    assert_eq!(events[1].subject, None);
    for file in [
        setup.db.clone(),
        PathBuf::from(format!("{}-wal", setup.db.display())),
    ] {
        let bytes = std::fs::read(&file).unwrap_or_default();
        assert!(
            !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
            "{} holds the candidate",
            file.display()
        );
    }
    // The summaries still work with the new kind.
    let status = setup
        .home
        .skillvolution()
        .arg("--db")
        .arg(&setup.db)
        .args(["telemetry", "summary"])
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(
        mcp.call("usage_report", json!({"history": true}))["events_by_kind"]
            .to_string()
            .contains("compare")
    );
}

#[test]
fn publish_refuses_a_new_skill_whose_best_match_was_not_compared() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    let mut mcp = setup.serve();

    let refused = mcp.refused("publish_skill", new_skill("new-lesson", RUST_QUERY));
    assert!(refused.contains("rust-async"), "{refused}");
    assert!(refused.contains("compare_candidate"), "{refused}");
    assert!(refused.contains("compared_with"), "{refused}");
    let vault = Vault::open(&setup.db).unwrap();
    assert_eq!(vault.published_version("new-lesson").unwrap(), 0);
    let rejected = support::events(&setup.db, Some("publish_rejected"));
    assert_eq!(rejected.len(), 1);

    let mut other = new_skill("new-lesson", RUST_QUERY);
    other["compared_with"] = json!(["something-else"]);
    mcp.refused("publish_skill", other);

    let mut named = new_skill("new-lesson", RUST_QUERY);
    named["compared_with"] = json!(["rust-async"]);
    let published = mcp.call("publish_skill", named);
    assert_eq!(published["version"], 1);
}

#[test]
fn publish_only_requires_the_single_best_match() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    setup.skill("close-copy", "rust async runtime tokio extra");
    let mut mcp = setup.serve();

    let mut args = new_skill("new-lesson", RUST_QUERY);
    args["compared_with"] = json!(["rust-async"]);
    assert_eq!(mcp.call("publish_skill", args)["version"], 1);
}

#[test]
fn publish_does_not_check_a_new_version_or_an_empty_vault_or_a_dissimilar_skill() {
    let setup = Setup::new(true);
    let mut mcp = setup.serve();
    // Nothing in the vault.
    mcp.call("publish_skill", new_skill("twin-a", RUST_QUERY));
    // Nothing similar.
    mcp.call(
        "publish_skill",
        new_skill("pasta-recipe", "cooking pasta bread"),
    );
    // A new id that resembles twin-a is refused...
    mcp.refused("publish_skill", new_skill("twin-b", RUST_QUERY));
    let mut named = new_skill("twin-b", RUST_QUERY);
    named["compared_with"] = json!(["twin-a"]);
    mcp.call("publish_skill", named);
    // ...but a new version of twin-a, which twin-b now resembles, is not checked.
    let mut update = new_skill("twin-a", RUST_QUERY);
    update["expected_version"] = json!(1);
    assert_eq!(mcp.call("publish_skill", update)["version"], 2);
}

#[test]
fn publish_agent_is_checked_like_publish_skill() {
    let setup = Setup::new(true);
    setup.agent_of("reviewer-one", "reviews rust diffs for races");
    let mut mcp = setup.serve();

    let refused = mcp.refused(
        "publish_agent",
        new_agent("reviewer-two", "reviews rust diffs for races"),
    );
    assert!(refused.contains("reviewer-one"), "{refused}");
    let vault = Vault::open(&setup.db).unwrap();
    assert_eq!(vault.published_version("reviewer-two").unwrap(), 0);

    let mut named = new_agent("reviewer-two", "reviews rust diffs for races");
    named["compared_with"] = json!(["reviewer-one"]);
    assert_eq!(mcp.call("publish_agent", named)["version"], 1);

    // A skill with the same words does not count for an agent.
    setup.skill("skill-one", "writes changelog entries for releases");
    mcp.call(
        "publish_agent",
        new_agent("writer-one", "writes changelog entries for releases"),
    );
}

#[test]
fn without_system1_an_unrelated_new_entry_is_never_refused_for_a_lexical_match() {
    let setup = Setup::new(false);
    let mut mcp = setup.serve();
    mcp.call(
        "publish_skill",
        new_skill(
            "compose-wait",
            "Use when a compose service is not yet healthy",
        ),
    );
    // "Use when ..." matches every skill lexically; that is no resemblance.
    let found = mcp.call(
        "compare_candidate",
        candidate(
            "sourdough-rise",
            "Use when a sourdough starter will not rise",
        ),
    );
    assert_eq!(found["engine"], "lexical");
    assert_eq!(match_ids(&found), ["compose-wait"]);
    let published = mcp.call(
        "publish_skill",
        new_skill(
            "sourdough-rise",
            "Use when a sourdough starter will not rise",
        ),
    );
    assert_eq!(published["version"], 1);

    // Agents: single letters are no longer substrings of every agent text.
    setup.agent_of("reviewer-one", "reviews rust diffs for races");
    let found = mcp.call(
        "compare_candidate",
        json!({"kind": "agent", "id": "baker", "description": "Use when kneading a sourdough starter",
               "content": agent_body("kneads dough")}),
    );
    assert!(match_ids(&found).is_empty(), "{found}");
    mcp.call(
        "publish_agent",
        new_agent("baker", "Use when kneading a sourdough starter"),
    );
}

#[test]
fn field_errors_still_come_before_the_comparison() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    let mut mcp = setup.serve();

    let mut discard = new_skill("new-lesson", RUST_QUERY);
    discard["verdict"] = json!("discard");
    assert!(mcp.refused("publish_skill", discard).contains("discarded"));
}

fn skill_file(dir: &Path, id: &str, text: &str) -> PathBuf {
    let file = dir.join(format!("{id}.md"));
    std::fs::write(
        &file,
        format!(
            "---\nname: {id}\ndescription: {text}\n---\n{}",
            support::sectioned(text)
        ),
    )
    .unwrap();
    file
}

#[test]
fn cli_publish_prints_what_the_file_resembles_and_publishes_anyway() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    let mut mcp = setup.serve();
    // Waits for the daemon to fill the vault's vectors, which the CLI does not.
    mcp.call("search_skills", json!({"query": RUST_QUERY}));
    let file = skill_file(setup.home.path(), "new-copy", RUST_QUERY);

    let output = setup
        .home
        .skillvolution()
        .arg("--db")
        .arg(&setup.db)
        .arg("publish")
        .arg(&file)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("Published new-copy v1"), "{stdout}");
    assert!(
        stderr.contains("rust-async v1 (similarity 1.000)"),
        "{stderr}"
    );
}

#[test]
fn cli_publish_falls_back_to_lexical_and_never_fails_on_it() {
    let setup = Setup::new(false);
    let text = "rust async runtime tokio executor";
    setup.skill("tokio-runtime", text);
    let file = skill_file(setup.home.path(), "new-copy", text);

    let output = setup
        .home
        .skillvolution()
        .arg("--db")
        .arg(&setup.db)
        .arg("publish")
        .arg(&file)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("tokio-runtime v1"), "{stderr}");
    assert!(!stderr.contains("similarity"), "{stderr}");
}

/// The daemon outlives the project that started it: it must not pin that folder.
#[cfg(target_os = "linux")]
#[test]
fn the_daemon_runs_in_the_system1_directory() {
    let setup = setup_with_four_skills();
    let mut mcp = setup.serve();
    mcp.call("search_skills", json!({"query": RUST_QUERY}));
    let daemons = system1_common::daemons(&setup.home);
    assert_eq!(daemons.len(), 1, "{daemons:?}");
    let cwd = std::fs::read_link(format!("/proc/{}/cwd", daemons[0].0)).unwrap();
    assert_eq!(
        cwd.canonicalize().unwrap(),
        setup.home.system1_dir().canonicalize().unwrap()
    );
}

#[test]
fn compare_waits_for_a_cold_daemon_longer_than_search_does() {
    let setup = Setup::new(true);
    setup.skill("rust-async", RUST_QUERY);
    // Loading outlasts `search_wait_ms` (2 s): a search goes lexical, the comparison waits.
    let mut mcp = setup.serve_with_model_loading_for(Duration::from_millis(4_000));
    let found = mcp.call("compare_candidate", candidate("new-lesson", RUST_QUERY));
    assert_eq!(found["engine"], "system1", "{found}");
    assert_eq!(match_ids(&found), ["rust-async"]);
}
