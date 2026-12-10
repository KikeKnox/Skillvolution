//! Runs the real `skillvolution-system1 serve` with the fake scorer, each test in its own HOME
//! so it never touches `~/.skillvolution` nor another test's daemon. The fake embeds by feature
//! hashing and scores the best cosine, reading and writing real rows in a minimal vault.

use interprocess::local_socket::{GenericFilePath, Stream, prelude::*};
use rusqlite::{Connection, params};
use skillvolution_system1::protocol::{
    ItemRef, Kind, Request, Response, THRESHOLD, VAULT_SCHEMA_VERSION, shown_score,
};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// Long enough that no daemon exits on its own in a test about something else.
const LONG_GRACE_MS: u64 = 60_000;
/// How long a test waits for something that should happen almost at once.
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

/// A private HOME. On Windows the pipe is named after the user, so each home gets its own.
struct Home {
    dir: TempDir,
    user: String,
    /// An empty vault, for the tests about something else.
    vault: PathBuf,
}

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let user = format!(
            "s1-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = TempDir::new().unwrap();
        let vault = dir.path().join("empty.db");
        create_vault(&vault);
        Home { dir, user, vault }
    }

    /// The daemon binary in fake mode, with this home.
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skillvolution-system1"));
        command
            .env("HOME", self.dir.path())
            .env("USERNAME", &self.user)
            .env_remove("USERPROFILE")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env("SKILLVOLUTION_SYSTEM1_FAKE", "1");
        command
    }

    fn serve(&self, grace_ms: u64) -> Daemon {
        let child = self
            .command()
            .arg("serve")
            .env("SKILLVOLUTION_SYSTEM1_GRACE_MS", grace_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Daemon(child)
    }

    fn system1_dir(&self) -> PathBuf {
        self.dir.path().join(".skillvolution/system1")
    }

    /// A new empty vault named `name` in this home.
    fn new_vault(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        create_vault(&path);
        path
    }

    #[cfg(unix)]
    fn socket(&self) -> PathBuf {
        self.dir.path().join(".skillvolution/system1/system1.sock")
    }

    #[cfg(windows)]
    fn socket(&self) -> PathBuf {
        PathBuf::from(format!(r"\\.\pipe\skillvolution-system1-{}", self.user))
    }

    /// Connects as soon as a daemon listens, failing the test if none does within `WAIT`.
    fn connect(&self) -> Conn {
        let socket = self.socket();
        let deadline = Instant::now() + WAIT;
        loop {
            let name = socket.as_os_str().to_fs_name::<GenericFilePath>().unwrap();
            match Stream::connect(name) {
                Ok(stream) => {
                    // Named pipes on Windows have no I/O timeouts.
                    #[cfg(unix)]
                    stream.set_recv_timeout(Some(WAIT)).unwrap();
                    return Conn(BufReader::new(stream));
                }
                Err(err) if Instant::now() > deadline => panic!("no daemon listens: {err}"),
                Err(_) => sleep(POLL),
            }
        }
    }
}

/// A spawned daemon, killed on drop so a failing test leaks no process.
struct Daemon(Child);

impl Daemon {
    fn status(&mut self) -> Option<ExitStatus> {
        self.0.try_wait().unwrap()
    }

    fn wait_exit(&mut self) -> Option<ExitStatus> {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if let Some(status) = self.status() {
                return Some(status);
            }
            sleep(POLL);
        }
        None
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Conn(BufReader<Stream>);

impl Conn {
    fn ask(&mut self, request: &Request) -> Response {
        let mut line = serde_json::to_string(request).unwrap();
        line.push('\n');
        self.0.get_mut().write_all(line.as_bytes()).unwrap();
        let mut reply = String::new();
        self.0.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    fn hello(&mut self, vault: &Path) -> Response {
        self.ask(&Request::Hello {
            version: env!("CARGO_PKG_VERSION").into(),
            vault: vault.to_str().unwrap().into(),
        })
    }

    /// Asks for scores until the daemon has the vectors, failing the test if it answers
    /// anything but `NotReady` in the meantime or still lacks them after `WAIT`.
    fn scores(&mut self, query: &str, vault: &Path, items: &[ItemRef]) -> Vec<(String, f32)> {
        let request = score(query, vault, items);
        let deadline = Instant::now() + WAIT;
        loop {
            match self.ask(&request) {
                Response::Scores { scores } => return scores,
                Response::NotReady if Instant::now() < deadline => sleep(POLL),
                other => panic!("no scores: {other:?}"),
            }
        }
    }
}

fn score(query: &str, vault: &Path, items: &[ItemRef]) -> Request {
    Request::Score {
        query: query.into(),
        vault: vault.to_str().unwrap().into(),
        kind: Kind::Skill,
        items: items.to_vec(),
    }
}

fn welcome() -> Response {
    Response::Welcome {
        version: env!("CARGO_PKG_VERSION").into(),
        ready: true,
    }
}

fn item(id: &str) -> ItemRef {
    ItemRef {
        id: id.into(),
        version: 1,
    }
}

/// Only what the daemon reads of a vault: its identity, `current_skills` and `vectors`. In
/// WAL mode, as the main binary creates a vault.
fn create_vault(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA application_id = {};
         PRAGMA user_version = {VAULT_SCHEMA_VERSION};
         CREATE TABLE revisions (
             id TEXT NOT NULL, version INTEGER NOT NULL, description TEXT NOT NULL,
             tags TEXT NOT NULL, content TEXT NOT NULL, PRIMARY KEY (id, version));
         CREATE VIEW current_skills AS
             SELECT id, version, description, tags, content FROM revisions r
             WHERE version = (SELECT MAX(version) FROM revisions p WHERE p.id = r.id);
         CREATE TABLE vectors (
             id TEXT NOT NULL, version INTEGER NOT NULL, slot INTEGER NOT NULL,
             model TEXT NOT NULL, text_version INTEGER NOT NULL, dim INTEGER NOT NULL,
             vector BLOB NOT NULL,
             PRIMARY KEY (id, version, slot, model, text_version),
             FOREIGN KEY (id, version) REFERENCES revisions(id, version) ON DELETE CASCADE);",
        0x534B_5631
    ))
    .unwrap();
}

fn connect_vault(vault: &Path) -> Connection {
    let conn = Connection::open(vault).unwrap();
    conn.busy_timeout(WAIT).unwrap();
    conn
}

/// Publishes version 1 of `id`, its description and body both `text`, with no tags.
fn publish(vault: &Path, id: &str, text: &str) {
    connect_vault(vault)
        .execute(
            "INSERT INTO revisions (id, version, description, tags, content)
             VALUES (?1, 1, ?2, '', ?2)",
            params![id, text],
        )
        .unwrap();
}

fn vector_rows(vault: &Path) -> i64 {
    connect_vault(vault)
        .query_row("SELECT COUNT(*) FROM vectors", [], |row| row.get(0))
        .unwrap()
}

/// The fake's score of a text with `shared` words in common with the query, where neither
/// repeats a word: the cosine of the two bags of words.
fn cosine(shared: usize, query_words: usize, text_words: usize) -> f32 {
    shared as f32 / ((query_words * text_words) as f32).sqrt()
}

fn assert_scores(actual: &[(String, f32)], expected: &[(&str, f32)]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for ((id, score), (want_id, want)) in actual.iter().zip(expected) {
        assert_eq!(id, want_id, "{actual:?}");
        assert!((score - want).abs() < 1e-6, "{id}: {score} vs {want}");
    }
}

/// Whether `needle` appears in any file under `path` (or in `path` itself).
fn found_on_disk(path: &Path, needle: &[u8]) -> bool {
    if path.is_dir() {
        return std::fs::read_dir(path)
            .unwrap()
            .any(|entry| found_on_disk(&entry.unwrap().path(), needle));
    }
    std::fs::read(path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle))
}

#[test]
fn hello_reports_the_version_and_readiness() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
}

#[test]
fn hello_answers_without_opening_the_vault() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let absent = home.dir.path().join("absent.db");
    let mut conn = home.connect();
    assert_eq!(conn.hello(&absent), welcome());
    // Its backfill fails in the background and never creates the vault. Once it has, a
    // score on that vault is an error.
    let deadline = Instant::now() + WAIT;
    let answer = loop {
        match conn.ask(&score("q", &absent, &[item("a")])) {
            Response::NotReady if Instant::now() < deadline => sleep(POLL),
            answer => break answer,
        }
    };
    assert!(matches!(answer, Response::Error { .. }), "{answer:?}");
    assert!(!absent.exists());
}

#[test]
fn a_score_with_a_missing_vector_answers_not_ready_then_scores_after_backfill() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let vault = home.new_vault("vault.db");
    publish(&vault, "duckdb-shards", "Partition a DuckDB dataset.");
    publish(&vault, "tls-roots", "Trust a self-signed TLS root");
    let items = [item("duckdb-shards"), item("tls-roots")];
    let query = "partition duckdb shards";

    // No hello: nothing has filled the vault yet.
    let mut conn = home.connect();
    assert_eq!(conn.ask(&score(query, &vault, &items)), Response::NotReady);
    let scores = conn.scores(query, &vault, &items);
    assert_scores(
        &scores,
        &[("duckdb-shards", cosine(2, 3, 4)), ("tls-roots", 0.0)],
    );
    // One item above the threshold, one below.
    assert!(shown_score(scores[0].1) >= THRESHOLD);
    assert!(shown_score(scores[1].1) < THRESHOLD);
    // Two texts per item.
    assert_eq!(vector_rows(&vault), 4);
}

#[test]
fn hello_fills_the_vault_in_the_background() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let vault = home.new_vault("vault.db");
    publish(&vault, "duckdb-shards", "Partition a DuckDB dataset.");

    assert_eq!(home.connect().hello(&vault), welcome());
    let deadline = Instant::now() + WAIT;
    while vector_rows(&vault) < 2 {
        assert!(Instant::now() < deadline, "the vault was never filled");
        sleep(POLL);
    }
}

#[test]
fn a_skill_published_mid_session_is_scored_after_backfill() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let vault = home.new_vault("vault.db");
    publish(&vault, "duckdb-shards", "Partition a DuckDB dataset.");
    let mut conn = home.connect();
    assert_eq!(conn.hello(&vault), welcome());
    let query = "partition duckdb shards";
    conn.scores(query, &vault, &[item("duckdb-shards")]);

    publish(&vault, "shards", "Write hive shards");
    let items = [item("duckdb-shards"), item("shards")];
    assert_eq!(conn.ask(&score(query, &vault, &items)), Response::NotReady);
    assert_scores(
        &conn.scores(query, &vault, &items),
        &[
            ("duckdb-shards", cosine(2, 3, 4)),
            ("shards", cosine(1, 3, 3)),
        ],
    );
}

#[test]
fn two_vaults_are_served_by_one_daemon() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let first = home.new_vault("first.db");
    let second = home.new_vault("second.db");
    publish(&first, "a", "rust async runtime");
    publish(&second, "a", "cooking pasta");
    publish(&second, "b", "rust async");

    let mut conn = home.connect();
    assert_eq!(conn.hello(&first), welcome());
    assert_eq!(conn.hello(&second), welcome());
    let query = "rust async runtime";
    assert_scores(&conn.scores(query, &first, &[item("a")]), &[("a", 1.0)]);
    assert_scores(
        &conn.scores(query, &second, &[item("a"), item("b")]),
        &[("a", 0.0), ("b", cosine(2, 3, 2))],
    );
}

#[test]
fn a_vault_of_another_schema_answers_error() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let vault = home.new_vault("vault.db");
    publish(&vault, "a", "rust async runtime");
    connect_vault(&vault)
        .pragma_update(None, "user_version", VAULT_SCHEMA_VERSION + 1)
        .unwrap();

    let answer = home.connect().ask(&score("rust", &vault, &[item("a")]));
    assert!(matches!(answer, Response::Error { .. }), "{answer:?}");
    assert_eq!(vector_rows(&vault), 0);
}

#[test]
fn the_query_never_reaches_disk() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let vault = home.new_vault("vault.db");
    publish(&vault, "a", "rust async runtime");
    // Held open throughout, so the WAL is still there to scan: SQLite deletes it when the
    // last connection closes. A read opens the WAL on this connection.
    let held = connect_vault(&vault);
    let _: i64 = held
        .query_row("SELECT COUNT(*) FROM revisions", [], |row| row.get(0))
        .unwrap();
    let token = "zqxvirtuoso7319";

    let mut conn = home.connect();
    assert_eq!(conn.hello(&vault), welcome());
    conn.scores(&format!("rust {token} runtime"), &vault, &[item("a")]);
    assert_eq!(conn.ask(&Request::Shutdown), Response::Bye);

    // The scan finds what the vault holds: the item's own text in the main file, and a row
    // written now in the WAL.
    publish(&vault, "b", "walcontrol4421");
    let wal = PathBuf::from(format!("{}-wal", vault.display()));
    assert!(wal.exists());
    assert!(found_on_disk(&wal, b"walcontrol4421"));
    assert!(found_on_disk(&vault, b"async runtime"));
    for path in [vault.as_path(), wal.as_path(), home.system1_dir().as_path()] {
        assert!(!found_on_disk(path, token.as_bytes()), "{}", path.display());
    }
    drop(held);
}

#[test]
fn backfill_subcommand_fills_a_vault() {
    let home = Home::new();
    let vault = home.new_vault("vault.db");
    publish(&vault, "a", "rust async runtime");
    publish(&vault, "b", "cooking pasta");

    let backfill = || {
        let output = home
            .command()
            .args(["backfill", "--vault"])
            .arg(&vault)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(backfill(), "vectors: 4 computed\n");
    assert_eq!(vector_rows(&vault), 4);
    assert_eq!(backfill(), "vectors: 0 computed\n");
}

#[test]
fn serve_deletes_the_old_vector_cache() {
    let home = Home::new();
    let cache = home.system1_dir().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("model.v2.bin"), b"old").unwrap();

    let _daemon = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
    assert!(!cache.exists());
}

#[test]
fn a_second_serve_exits_when_one_is_already_running() {
    let home = Home::new();
    let mut first = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());

    let status = home.serve(LONG_GRACE_MS).wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    assert!(first.status().is_none(), "the first daemon stopped");
    assert_eq!(home.connect().hello(&home.vault), welcome());
}

#[cfg(unix)]
#[test]
fn a_stale_socket_file_does_not_block_a_new_daemon() {
    let home = Home::new();
    // Killed with SIGKILL, a daemon cannot remove its socket file. (A listener made in this
    // test would not do: a child that another test thread is forking may still hold it.)
    let mut killed = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
    killed.0.kill().unwrap();
    killed.0.wait().unwrap();
    assert!(home.socket().exists());

    let _daemon = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
}

#[test]
fn the_daemon_exits_after_the_grace_period_with_no_connections() {
    let home = Home::new();
    let mut daemon = home.serve(300);
    assert_eq!(home.connect().hello(&home.vault), welcome());

    let status = daemon.wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    #[cfg(unix)]
    assert!(!home.socket().exists(), "the socket file was left behind");
}

#[test]
fn a_new_connection_during_grace_keeps_it_alive() {
    let home = Home::new();
    let mut daemon = home.serve(500);
    assert_eq!(home.connect().hello(&home.vault), welcome());

    sleep(Duration::from_millis(250));
    let mut kept = home.connect();
    sleep(Duration::from_millis(1_000));
    assert!(daemon.status().is_none(), "the daemon exited with a client");
    assert_eq!(kept.hello(&home.vault), welcome());

    drop(kept);
    assert!(
        daemon.wait_exit().is_some(),
        "the daemon outlived its last client"
    );
}

/// Waits for one of two daemons to exit, checks it exited cleanly and the other did not, and
/// returns the other.
fn one_exits<'a>(first: &'a mut Daemon, second: &'a mut Daemon) -> &'a mut Daemon {
    let deadline = Instant::now() + WAIT;
    let (status, survivor) = loop {
        if let Some(status) = first.status() {
            break (status, second);
        }
        if let Some(status) = second.status() {
            break (status, first);
        }
        assert!(Instant::now() < deadline, "both daemons are still running");
        sleep(POLL);
    };
    assert!(status.success(), "{status:?}");
    assert!(survivor.status().is_none(), "no daemon is left");
    survivor
}

#[test]
fn two_concurrent_starts_leave_exactly_one_daemon() {
    let home = Home::new();
    let mut first = home.serve(LONG_GRACE_MS);
    let mut second = home.serve(LONG_GRACE_MS);

    one_exits(&mut first, &mut second);
    assert_eq!(home.connect().hello(&home.vault), welcome());
}

#[cfg(unix)]
#[test]
fn two_concurrent_starts_on_a_stale_socket_leave_one_reachable_daemon() {
    let home = Home::new();
    let mut killed = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
    killed.0.kill().unwrap();
    killed.0.wait().unwrap();
    assert!(home.socket().exists());

    let mut first = home.serve(LONG_GRACE_MS);
    let mut second = home.serve(LONG_GRACE_MS);
    let survivor = one_exits(&mut first, &mut second);

    // The daemon that gave up left the live one's socket in place.
    assert!(home.socket().exists());
    assert_eq!(home.connect().hello(&home.vault), welcome());
    assert!(survivor.status().is_none());
}

#[cfg(unix)]
#[test]
fn a_daemon_whose_socket_file_vanished_keeps_a_second_one_from_starting() {
    // The state a lost start race used to leave: a live daemon on an unlinked socket file.
    // A second daemon then bound a new file, which the first removed when it exited.
    let home = Home::new();
    let mut first = home.serve(LONG_GRACE_MS);
    let mut held = home.connect();
    assert_eq!(held.hello(&home.vault), welcome());
    std::fs::remove_file(home.socket()).unwrap();

    let status = home.serve(LONG_GRACE_MS).wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");

    assert_eq!(held.ask(&Request::Shutdown), Response::Bye);
    assert!(first.wait_exit().is_some(), "the first daemon did not stop");
    let _next = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(&home.vault), welcome());
}

#[test]
fn shutdown_stops_the_daemon_even_with_other_clients_connected() {
    let home = Home::new();
    let mut daemon = home.serve(LONG_GRACE_MS);
    let mut other = home.connect();
    assert_eq!(other.hello(&home.vault), welcome());

    assert_eq!(home.connect().ask(&Request::Shutdown), Response::Bye);

    let status = daemon.wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    #[cfg(unix)]
    assert!(!home.socket().exists(), "the socket file was left behind");
}
