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

/// A setup whose skills score 1.0, 0.75, 0.5 and 0.25 for the query `RUST_QUERY`: each has
/// four words, of which that many are the query's.
fn setup_with_four_skills() -> Setup {
    let setup = Setup::new(true);
    setup.skill("full-match", "rust async runtime tokio");
    setup.skill("three-words", "rust async runtime web");
    setup.skill("two-words", "rust async web server");
    setup.skill("one-word", "rust cooking pasta bread");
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
                "Describe what you are about to do in your next steps, with which technologies and which tools, in any language"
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
    // 0.5 clears the 0.350 threshold but would not clear 0.700.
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
fn a_killed_daemon_falls_back_to_lexical_within_two_seconds_then_restarts() {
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

    let started = Instant::now();
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert!(started.elapsed() < Duration::from_millis(2500));
    assert_eq!(page["engine"], "lexical");
    assert!(
        page["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("score").is_none())
    );

    // The next search reconnects, starting the daemon again.
    let page = mcp.call("search_skills", json!({"query": RUST_QUERY}));
    assert_eq!(page["engine"], "system1");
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
