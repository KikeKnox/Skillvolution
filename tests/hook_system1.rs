//! The prompt hook with System 1 enabled: it asks a running daemon (the fake scorer: the
//! cosine of the bags of words of the prompt and an item's text, or a scripted daemon on its
//! socket) and falls back to the lexical path at once when the daemon cannot answer in time.

#[path = "support/mod.rs"]
mod support;
mod system1_common;

use interprocess::local_socket::{GenericFilePath, ListenerOptions, prelude::*};
use serde_json::{Value, json};
use skillvolution::vault::Vault;
use skillvolution_system1::paths::socket_name;
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread::sleep,
    time::{Duration, Instant},
};
use support::{Draft, StoredEvent, events};
use system1_common::Home;

/// Small waits, so every fallback stays fast, yet each longer than starting the hook and
/// running the lexical search on a slow CI machine: a fallback is timed against its wait, and
/// waiting twice must not fit.
const HELLO_WAIT_MS: u64 = 250;
const HOOK_SCORE_WAIT_MS: u64 = 300;

/// A private HOME with System 1 installed and enabled with the small waits, and a vault.
struct Setup {
    home: Home,
    db: PathBuf,
}

impl Setup {
    fn new() -> Setup {
        let home = Home::new();
        home.install();
        std::fs::write(
            home.path().join(".skillvolution/config.toml"),
            format!(
                "[system1]\nenabled = true\nhello_wait_ms = {HELLO_WAIT_MS}\n\
                 hook_score_wait_ms = {HOOK_SCORE_WAIT_MS}\n"
            ),
        )
        .unwrap();
        let db = home.path().join("vault.db");
        Setup { home, db }
    }

    /// A setup whose skills score, for `RUST_PROMPT`, 1.0, 0.75 twice, 0.5 twice, about 0.19 (just
    /// under the 0.200 threshold; seven words, one the prompt's) and 0: the others have four words,
    /// of which that many are the prompt's. Their vectors are in
    /// the vault.
    fn with_seven_skills() -> Setup {
        let setup = Setup::new();
        setup.skill("a-full-match", "rust async runtime tokio");
        setup.skill("b-three-words", "rust async runtime web");
        setup.skill("c-three-words", "async runtime tokio cooking");
        setup.skill("d-two-words", "rust async web server");
        setup.skill("e-two-words", "rust tokio pasta bread");
        setup.skill("f-one-word", "rust cooking pasta oven flour yeast bread");
        setup.skill("g-no-word", "cooking pasta bread oven");
        setup.backfill();
        setup
    }

    fn skill(&self, id: &str, text: &str) {
        let mut vault = Vault::open(&self.db).unwrap();
        let draft = Draft::new(id).description(text).content(text);
        vault.propose(&draft.proposal()).unwrap();
    }

    /// Computes the vectors the vault lacks, as `install` and the daemon do.
    fn backfill(&self) {
        let output = self
            .daemon()
            .args(["backfill", "--vault"])
            .arg(&self.db)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn daemon(&self) -> Command {
        let mut command = Command::new(system1_common::daemon_binary());
        self.home.isolate(&mut command);
        command
    }

    /// Starts the fake daemon, as the MCP server would (the hook never starts it), and waits
    /// until its model is ready.
    fn serve(&self) {
        let mut daemon = self
            .daemon()
            .arg("serve")
            // Alive for the whole test; `Home` kills it.
            .env("SKILLVOLUTION_SYSTEM1_GRACE_MS", "60000")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Reaped when killed.
        std::thread::spawn(move || daemon.wait());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = self
                .home
                .skillvolution()
                .args(["--db", self.db.to_str().unwrap(), "system1", "status"])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&status.stdout).contains("model verified: yes") {
                return;
            }
            assert!(Instant::now() < deadline, "the daemon did not start");
            sleep(Duration::from_millis(20));
        }
    }

    /// Runs the prompt hook on `prompt`: the context it injects, if any, and how long it took.
    fn hook(&self, prompt: &str) -> (Option<String>, Duration) {
        let started = Instant::now();
        let mut child = self
            .home
            .skillvolution()
            .arg("--db")
            .arg(&self.db)
            .args(["hook", "prompt"])
            .args(["--client", "codex", "--project", "proj"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = json!({"session_id": "s-1", "prompt": prompt}).to_string();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let elapsed = started.elapsed();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let context = (!stdout.trim().is_empty()).then(|| {
            let json: Value = serde_json::from_str(&stdout).unwrap();
            json["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .to_owned()
        });
        (context, elapsed)
    }

    fn last_suggest_event(&self) -> StoredEvent {
        events(&self.db, Some("suggest"))
            .pop()
            .expect("no suggest event")
    }
}

const RUST_PROMPT: &str = "rust async runtime tokio";

/// The skill lines of a hook context.
fn lines(context: &str) -> Vec<&str> {
    context
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect()
}

#[test]
fn system1_suggestions_are_all_above_threshold_with_scores() {
    // Not beside the timed tests: a busy machine would slow their hooks.
    let _env = system1_common::lock_env();
    let setup = Setup::with_seven_skills();
    setup.serve();

    let (context, _) = setup.hook(RUST_PROMPT);
    let context = context.expect("no suggestion");
    let description = |text: &str| format!("{text} [helped 0, failed 0]");
    assert_eq!(
        lines(&context),
        [
            format!(
                "- a-full-match v1 (score 1.000): {}",
                description("rust async runtime tokio")
            ),
            format!(
                "- b-three-words v1 (score 0.750): {}",
                description("rust async runtime web")
            ),
            format!(
                "- c-three-words v1 (score 0.750): {}",
                description("async runtime tokio cooking")
            ),
            format!(
                "- d-two-words v1 (score 0.500): {}",
                description("rust async web server")
            ),
            format!(
                "- e-two-words v1 (score 0.500): {}",
                description("rust tokio pasta bread")
            ),
        ]
    );
    assert!(context.starts_with("Skillvolution: vault skills matching this request:\n"));
    assert!(context.ends_with("After applying it, call report_skill_outcome."));
}

#[test]
fn a_net_failing_skill_is_not_suggested() {
    // Not beside the timed tests: a busy machine would slow their hooks.
    let _env = system1_common::lock_env();
    let setup = Setup::with_seven_skills();
    let vault = Vault::open(&setup.db).unwrap();
    for project in ["proja", "projb"] {
        vault
            .record_outcome("a-full-match", 1, "failed", "step 2 wrong", Some(project))
            .unwrap();
    }
    for project in ["proja", "projb"] {
        vault
            .record_outcome(
                "d-two-words",
                1,
                "not_applicable",
                "wrong task",
                Some(project),
            )
            .unwrap();
    }
    setup.serve();

    let (context, _) = setup.hook(RUST_PROMPT);
    let ids: Vec<String> = lines(&context.unwrap())
        .iter()
        .map(|line| line.split(' ').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["b-three-words", "c-three-words", "e-two-words"]);
    assert_eq!(setup.last_suggest_event().data["engine"], "system1");
}

/// Plays the daemon on the socket of the home this process entered: each request line goes
/// to `answer`, whose answer (if any) is sent back, and each `score` request to the returned
/// receiver.
fn scripted_daemon(
    answer: impl Fn(&Value) -> Option<Value> + Send + Clone + 'static,
) -> mpsc::Receiver<Value> {
    let socket = socket_name().unwrap();
    let name = socket.as_os_str().to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_sync().unwrap();
    let (sent, received) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (sent, answer) = (sent.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                while stream.read_line(&mut line).is_ok_and(|read| read > 0) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    if request.get("score").is_some() {
                        let _ = sent.send(request.clone());
                    }
                    if let Some(answer) = answer(&request) {
                        // The hook may have given up and gone.
                        let _ = writeln!(stream.get_mut(), "{answer}");
                    }
                    line.clear();
                }
            });
        }
    });
    received
}

/// How a scripted daemon answers a request: `None` is never.
type Script = fn(&Value) -> Option<Value>;

fn welcome(ready: bool) -> Value {
    json!({"welcome": {"version": skillvolution_system1::VERSION, "ready": ready}})
}

/// Every item of a score request at 1.0.
fn all_match(request: &Value) -> Value {
    let items = request["score"]["items"].as_array().unwrap();
    let scores: Vec<_> = items.iter().map(|i| json!([i["id"], 1.0])).collect();
    json!({"scores": {"scores": scores}})
}

/// Runs `case` with this process pointed at a fresh setup's home, so a scripted daemon
/// listens on that home's socket.
fn in_home<T>(case: impl FnOnce(&Setup) -> T) -> T {
    let _env = system1_common::lock_env();
    let setup = Setup::with_seven_skills();
    system1_common::enter(&setup.home);
    case(&setup)
}

/// A daemon the hook cannot use, and the most the hook may take to fall back from it.
struct Fallback {
    name: &'static str,
    /// `None`: no daemon at all.
    daemon: Option<Script>,
    /// One wait plus the hook's own time stays under it; waiting twice would not.
    bound: Duration,
    /// Score requests the daemon gets: the hook asks once and never again.
    scores_asked: usize,
}

#[test]
fn not_running_hung_not_ready_slow_and_not_ready_scores_fall_back_to_lexical() {
    let hello = Duration::from_millis(HELLO_WAIT_MS);
    let score = Duration::from_millis(HOOK_SCORE_WAIT_MS);
    let cases = [
        Fallback {
            name: "not running",
            daemon: None,
            bound: hello,
            scores_asked: 0,
        },
        Fallback {
            name: "hung",
            daemon: Some(|_| None),
            bound: 2 * hello,
            scores_asked: 0,
        },
        Fallback {
            name: "model not ready",
            daemon: Some(|_| Some(welcome(false))),
            bound: hello,
            scores_asked: 0,
        },
        Fallback {
            name: "slow score",
            daemon: Some(|request| {
                if request.get("hello").is_some() {
                    return Some(welcome(true));
                }
                sleep(Duration::from_millis(HOOK_SCORE_WAIT_MS * 5));
                Some(all_match(request))
            }),
            bound: 2 * score,
            scores_asked: 1,
        },
        Fallback {
            name: "vectors not ready",
            daemon: Some(|request| {
                Some(if request.get("hello").is_some() {
                    welcome(true)
                } else {
                    json!("not_ready")
                })
            }),
            bound: score,
            scores_asked: 1,
        },
    ];
    for case in cases {
        in_home(|setup| {
            let requests = case.daemon.map(scripted_daemon);
            let (context, elapsed) = setup.hook(RUST_PROMPT);
            let name = case.name;
            assert!(elapsed < case.bound, "{name}: took {elapsed:?}");
            let asked = requests.map_or(0, |requests| requests.try_iter().count());
            assert_eq!(asked, case.scores_asked, "{name}");
            assert_eq!(
                setup.last_suggest_event().data["engine"],
                "lexical",
                "{name}"
            );
            if let Some(context) = context {
                assert!(!context.contains("(score "), "{name}: {context}");
            }
        });
    }
}

/// SQLite gives no path that is not UTF-8, and the daemon names a vault by its path.
#[cfg(target_os = "linux")]
#[test]
fn a_vault_at_a_non_utf8_path_falls_back_to_lexical() {
    use std::os::unix::ffi::OsStrExt;
    let mut setup = Setup::new();
    setup.db = setup
        .home
        .path()
        .join(std::ffi::OsStr::from_bytes(b"vault-\xff.db"));
    setup.skill("a-full-match", RUST_PROMPT);

    let (context, _) = setup.hook(RUST_PROMPT);
    assert!(context.unwrap().contains("a-full-match"));
    assert_eq!(setup.last_suggest_event().data["engine"], "lexical");
}

#[test]
fn a_huge_prompt_is_capped_and_answered_in_time() {
    in_home(|setup| {
        let requests = scripted_daemon(|request| {
            Some(if request.get("hello").is_some() {
                welcome(true)
            } else {
                all_match(request)
            })
        });
        // 8 chunks × 512 tokens × ~4 characters, of two bytes each.
        let prompt = format!("{RUST_PROMPT} {}", "é".repeat(40_000));

        let (context, elapsed) = setup.hook(&prompt);
        assert!(
            elapsed < Duration::from_millis(HOOK_SCORE_WAIT_MS),
            "took {elapsed:?}"
        );
        assert_eq!(lines(&context.unwrap()).len(), 7);
        let request = requests.try_recv().unwrap();
        let query = request["score"]["query"].as_str().unwrap();
        assert_eq!(query.chars().count(), 8 * 512 * 4);
        assert!(prompt.starts_with(query));
    });
}

#[test]
fn the_suggest_event_names_the_engine_and_not_the_prompt() {
    // Not beside the timed tests: a busy machine would slow their hooks.
    let _env = system1_common::lock_env();
    let setup = Setup::with_seven_skills();
    setup.serve();

    let (context, _) = setup.hook("rust async runtime tokio zebraunique");
    assert!(context.is_some());
    let event = setup.last_suggest_event();
    assert_eq!(event.session.as_deref(), Some("s-1"));
    assert_eq!(event.data["engine"], "system1");
    let suggested = event.data["suggested"].as_array().unwrap();
    assert_eq!(suggested.len(), 5);
    assert_eq!(
        suggested[0],
        json!({"id": "a-full-match", "version": 1, "score": 0.894})
    );
    assert_eq!(
        event.data.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["engine", "suggested"]
    );
    // A blank prompt is not scored, nor recorded.
    assert_eq!(setup.hook("  \n ").0, None);
    assert_eq!(events(&setup.db, Some("suggest")).len(), 1);
    // Nowhere in the vault (WAL included), the System 1 directory or any other file.
    assert_eq!(
        files_containing(setup.home.path(), b"zebraunique"),
        [] as [PathBuf; 0]
    );
}

/// The files under `dir` whose bytes contain `needle`.
fn files_containing(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_containing(&path, needle));
        } else if std::fs::read(&path)
            .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
        {
            found.push(path);
        }
    }
    found
}
