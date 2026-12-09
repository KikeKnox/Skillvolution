//! Runs the real `skillvolution-system1 serve` with the fake scorer, each test in its own HOME
//! so it never touches `~/.skillvolution` nor another test's daemon.

use interprocess::local_socket::{GenericFilePath, Stream, prelude::*};
use skillvolution_system1::protocol::{ItemRef, ItemText, Kind, Request, Response};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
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
}

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let user = format!(
            "s1-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        Home {
            dir: TempDir::new().unwrap(),
            user,
        }
    }

    fn serve(&self, grace_ms: u64) -> Daemon {
        let child = Command::new(env!("CARGO_BIN_EXE_skillvolution-system1"))
            .arg("serve")
            .env("HOME", self.dir.path())
            .env("USERNAME", &self.user)
            .env_remove("USERPROFILE")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env("SKILLVOLUTION_SYSTEM1_FAKE", "1")
            .env("SKILLVOLUTION_SYSTEM1_GRACE_MS", grace_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Daemon(child)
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

    fn hello(&mut self) -> Response {
        self.ask(&Request::Hello {
            version: env!("CARGO_PKG_VERSION").into(),
        })
    }
}

fn welcome() -> Response {
    Response::Welcome {
        version: env!("CARGO_PKG_VERSION").into(),
        ready: true,
    }
}

fn item(id: &str, hash: &str) -> ItemRef {
    ItemRef {
        id: id.into(),
        version: 1,
        hash: hash.into(),
    }
}

fn text(hash: &str, text: &str) -> ItemText {
    ItemText {
        hash: hash.into(),
        text: text.into(),
    }
}

#[test]
fn hello_reports_the_version_and_readiness() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());
}

#[test]
fn score_asks_for_missing_texts_then_scores_by_id() {
    let home = Home::new();
    let _daemon = home.serve(LONG_GRACE_MS);
    let score = Request::Score {
        query: "partition duckdb shards".into(),
        items: vec![item("duckdb-shards", "h1"), item("tls-roots", "h2")],
        kind: Kind::Skill,
    };
    let scores = Response::Scores {
        scores: vec![
            ("duckdb-shards".into(), 2.0 / 3.0),
            ("tls-roots".into(), 0.0),
        ],
    };

    let mut conn = home.connect();
    assert_eq!(
        conn.ask(&score),
        Response::NeedTexts {
            hashes: vec!["h1".into(), "h2".into()]
        }
    );
    let texts = Request::Texts {
        texts: vec![
            text("h1", "Partition a DuckDB dataset."),
            text("h2", "Trust a self-signed TLS root"),
        ],
    };
    assert_eq!(conn.ask(&texts), scores);

    // The texts are kept by hash, so another connection scores straight away.
    assert_eq!(home.connect().ask(&score), scores);
}

#[test]
fn a_second_serve_exits_when_one_is_already_running() {
    let home = Home::new();
    let mut first = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());

    let status = home.serve(LONG_GRACE_MS).wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    assert!(first.status().is_none(), "the first daemon stopped");
    assert_eq!(home.connect().hello(), welcome());
}

#[cfg(unix)]
#[test]
fn a_stale_socket_file_does_not_block_a_new_daemon() {
    let home = Home::new();
    // Killed with SIGKILL, a daemon cannot remove its socket file. (A listener made in this
    // test would not do: a child that another test thread is forking may still hold it.)
    let mut killed = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());
    killed.0.kill().unwrap();
    killed.0.wait().unwrap();
    assert!(home.socket().exists());

    let _daemon = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());
}

#[test]
fn the_daemon_exits_after_the_grace_period_with_no_connections() {
    let home = Home::new();
    let mut daemon = home.serve(300);
    assert_eq!(home.connect().hello(), welcome());

    let status = daemon.wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    #[cfg(unix)]
    assert!(!home.socket().exists(), "the socket file was left behind");
}

#[test]
fn a_new_connection_during_grace_keeps_it_alive() {
    let home = Home::new();
    let mut daemon = home.serve(500);
    assert_eq!(home.connect().hello(), welcome());

    sleep(Duration::from_millis(250));
    let mut kept = home.connect();
    sleep(Duration::from_millis(1_000));
    assert!(daemon.status().is_none(), "the daemon exited with a client");
    assert_eq!(kept.hello(), welcome());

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
    assert_eq!(home.connect().hello(), welcome());
}

#[cfg(unix)]
#[test]
fn two_concurrent_starts_on_a_stale_socket_leave_one_reachable_daemon() {
    let home = Home::new();
    let mut killed = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());
    killed.0.kill().unwrap();
    killed.0.wait().unwrap();
    assert!(home.socket().exists());

    let mut first = home.serve(LONG_GRACE_MS);
    let mut second = home.serve(LONG_GRACE_MS);
    let survivor = one_exits(&mut first, &mut second);

    // The daemon that gave up left the live one's socket in place.
    assert!(home.socket().exists());
    assert_eq!(home.connect().hello(), welcome());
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
    assert_eq!(held.hello(), welcome());
    std::fs::remove_file(home.socket()).unwrap();

    let status = home.serve(LONG_GRACE_MS).wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");

    assert_eq!(held.ask(&Request::Shutdown), Response::Bye);
    assert!(first.wait_exit().is_some(), "the first daemon did not stop");
    let _next = home.serve(LONG_GRACE_MS);
    assert_eq!(home.connect().hello(), welcome());
}

#[test]
fn shutdown_stops_the_daemon_even_with_other_clients_connected() {
    let home = Home::new();
    let mut daemon = home.serve(LONG_GRACE_MS);
    let mut other = home.connect();
    assert_eq!(other.hello(), welcome());

    assert_eq!(home.connect().ask(&Request::Shutdown), Response::Bye);

    let status = daemon.wait_exit();
    assert!(status.is_some_and(|status| status.success()), "{status:?}");
    #[cfg(unix)]
    assert!(!home.socket().exists(), "the socket file was left behind");
}
