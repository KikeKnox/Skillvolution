//! The System 1 daemon: one per user, on a local socket. It lives while a client is connected
//! and exits `grace` after the last one leaves. Queries live only in memory. Item vectors live
//! in each client's vault: the daemon fills the missing ones in the background and never
//! embeds an item while a client waits.

use crate::{
    paths,
    protocol::{ItemRef, Kind, Request, Response},
};
use anyhow::{Context, Result};
use interprocess::local_socket::{
    GenericFilePath, Listener, ListenerOptions, Name, Stream, prelude::*,
};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

/// How long the accept loop rests after an error, so a lasting one (no file descriptors
/// left) does not spin a core.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// What the daemon scores with: the real model, or a fake one in tests.
pub trait ItemScorer: Send + Sync {
    fn ready(&self) -> bool;
    /// Drops `vault`'s stale vectors and computes the missing ones; returns how many it
    /// computed. It takes as long as embedding takes: the daemon runs it on a thread of its own.
    fn backfill(&self, vault: &Path) -> Result<usize>;
    /// `(id, score)` for each distinct item id, in order of first appearance, from the head of
    /// `kind` over the item's vectors in `vault`; `NotReady` when one of them is missing.
    fn score(&self, query: &str, vault: &Path, items: &[ItemRef], kind: Kind) -> Result<Outcome>;
    /// `(id, similarity)` for each distinct item id, in order of first appearance, between
    /// the candidate with `texts` (its `item_texts`) and the item's vectors in `vault`;
    /// `NotReady` when one of them is missing. Nothing of the candidate is stored.
    fn similar(&self, texts: &[String], vault: &Path, items: &[ItemRef]) -> Result<Outcome>;
}

pub enum Outcome {
    Scores(Vec<(String, f32)>),
    NotReady,
}

/// Serves until no client has been connected for `grace`, or a client sends `Shutdown`.
/// Returns at once if another daemon already runs.
pub fn serve(scorer: Box<dyn ItemScorer>, grace: Duration) -> Result<()> {
    let socket = paths::socket_name()?;
    #[cfg(unix)]
    std::fs::create_dir_all(paths::system1_dir()?)?;
    let Some((listener, _owner)) = bind(&socket)? else {
        println!("already running");
        return Ok(());
    };

    let scoring = Arc::new(Scoring::new(Arc::from(scorer)));
    let connections = Arc::new(Connections::default());
    let accepted = Arc::clone(&connections);
    thread::spawn(move || accept(&listener, &scoring, &accepted));
    connections.wait_until_done(grace);

    // So the next start binds at once. Still under the lock, so the file is this daemon's.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

/// What makes a daemon the socket's only owner while it lives: a lock file on Unix, the pipe
/// itself on Windows.
#[cfg(unix)]
type Owner = std::fs::File;
#[cfg(windows)]
type Owner = ();

/// Takes the pipe, or returns `None` when a live daemon already holds it. The listener claims
/// the pipe's first instance, so creating it fails only while another daemon has it, and a
/// pipe never outlives its process: there is nothing stale to clear.
#[cfg(windows)]
fn bind(socket: &Path) -> Result<Option<(Listener, Owner)>> {
    match listen(socket) {
        Ok(listener) => Ok(Some((listener, ()))),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok(None),
        Err(err) => Err(err).with_context(|| format!("listen on {}", socket.display())),
    }
}

/// Takes the socket, or returns `None` when a live daemon already holds it. Only the holder
/// of `daemon.lock` binds, so a socket file it finds is a dead daemon's: removing it can
/// never take the socket from a live one.
#[cfg(unix)]
fn bind(socket: &Path) -> Result<Option<(Listener, Owner)>> {
    let Some(lock) = lock(&paths::system1_dir()?.join("daemon.lock"))? else {
        return Ok(None);
    };
    let _ = std::fs::remove_file(socket);
    let listener = listen(socket).with_context(|| format!("listen on {}", socket.display()))?;
    Ok(Some((listener, lock)))
}

/// Takes an exclusive lock on `path`, held until the returned file is dropped. Waits a moment
/// for a daemon that is exiting to let go of it; `None` if it is still held after that.
#[cfg(unix)]
fn lock(path: &Path) -> Result<Option<std::fs::File>> {
    use std::{io::ErrorKind, os::fd::AsRawFd, time::Instant};
    const WAIT: Duration = Duration::from_millis(500);
    const INTERVAL: Duration = Duration::from_millis(25);

    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let deadline = Instant::now() + WAIT;
    loop {
        // SAFETY: `flock` only reads the descriptor, which `file` keeps open.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(file));
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != ErrorKind::WouldBlock {
            return Err(err).with_context(|| format!("lock {}", path.display()));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(INTERVAL);
    }
}

fn name(socket: &Path) -> std::io::Result<Name<'_>> {
    socket.as_os_str().to_fs_name::<GenericFilePath>()
}

fn listen(socket: &Path) -> std::io::Result<Listener> {
    ListenerOptions::new().name(name(socket)?).create_sync()
}

fn send(mut stream: &Stream, message: &impl serde::Serialize) -> Result<()> {
    let mut line = serde_json::to_string(message)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    Ok(())
}

fn accept(listener: &Listener, scoring: &Arc<Scoring>, connections: &Arc<Connections>) {
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("accept: {err}");
                thread::sleep(ACCEPT_RETRY);
                continue;
            }
        };
        // Counted before the thread starts, so the grace period cannot end in between.
        let open = connections.open();
        let connections = Arc::clone(connections);
        let scoring = Arc::clone(scoring);
        thread::spawn(move || {
            let _open = open;
            // A broken connection only ends that client's session.
            let _ = handle(&stream, &scoring, &connections);
        });
    }
}

fn handle(stream: &Stream, scoring: &Scoring, connections: &Connections) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 {
        let response = match serde_json::from_str(&line) {
            Ok(request) => answer(request, scoring),
            Err(err) => Response::Error {
                message: format!("bad request: {err}"),
            },
        };
        line.clear();
        send(stream, &response)?;
        if response == Response::Bye {
            connections.stop();
            break;
        }
    }
    Ok(())
}

fn answer(request: Request, scoring: &Scoring) -> Response {
    match request {
        Request::Hello { vault, .. } => {
            let ready = scoring.scorer.ready();
            // Without the model a backfill could only fail; the first score after it loads
            // starts one.
            if ready {
                scoring.backfill(Path::new(&vault));
            }
            Response::Welcome {
                version: crate::VERSION.into(),
                ready,
            }
        }
        Request::Shutdown => Response::Bye,
        Request::Score {
            query,
            vault,
            kind,
            items,
        } => scoring.reply(Path::new(&vault), |vault| {
            scoring.scorer.score(&query, vault, &items, kind)
        }),
        Request::Similar {
            texts,
            vault,
            items,
        } => scoring.reply(Path::new(&vault), |vault| {
            scoring.scorer.similar(&texts, vault, &items)
        }),
    }
}

/// The scorer, shared by every connection, and the vaults it is filling now: at most one
/// backfill runs per vault, however many clients ask.
struct Scoring {
    scorer: Arc<dyn ItemScorer>,
    backfilling: Arc<Mutex<HashSet<PathBuf>>>,
}

impl Scoring {
    fn new(scorer: Arc<dyn ItemScorer>) -> Self {
        Scoring {
            scorer,
            backfilling: Arc::default(),
        }
    }

    /// The response to a request scored by `run` on `vault`. Scored even while that vault's
    /// backfill runs: every hello starts one, and an item counts as found only once all its
    /// vectors are written. A missing vector starts a backfill. The error text never carries
    /// the request's own text.
    fn reply(&self, vault: &Path, run: impl FnOnce(&Path) -> Result<Outcome>) -> Response {
        match run(vault) {
            Ok(Outcome::Scores(scores)) => Response::Scores { scores },
            Ok(Outcome::NotReady) => {
                self.backfill(vault);
                Response::NotReady
            }
            Err(err) => Response::Error {
                message: format!("{err:#}"),
            },
        }
    }

    /// Starts `vault`'s backfill on a thread of its own, unless it already runs, and returns
    /// at once. A failure (no such vault, another schema, even a panic) is only logged: the
    /// next hello or score tries again.
    fn backfill(&self, vault: &Path) {
        let vault = vault.to_path_buf();
        if !self.backfilling.lock().unwrap().insert(vault.clone()) {
            return;
        }
        let running = Running {
            backfilling: Arc::clone(&self.backfilling),
            vault,
        };
        let scorer = Arc::clone(&self.scorer);
        let spawned = thread::Builder::new().spawn(move || {
            if let Err(err) = scorer.backfill(&running.vault) {
                eprintln!(
                    "System 1 could not fill {}: {err:#}",
                    running.vault.display()
                );
            }
        });
        // On failure the closure, and with it `running`, is dropped: the vault is free again.
        if let Err(err) = spawned {
            eprintln!("System 1 could not start a backfill: {err}");
        }
    }
}

/// Marks a vault's backfill as running until dropped, also when the backfill panics.
struct Running {
    backfilling: Arc<Mutex<HashSet<PathBuf>>>,
    vault: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        // A poisoned lock still holds the set; the entry must go either way.
        let mut backfilling = self
            .backfilling
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        backfilling.remove(&self.vault);
    }
}

/// The number of open connections and whether a client asked to stop, with a signal whenever
/// either changes.
#[derive(Default)]
struct Connections {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    open: usize,
    stop: bool,
}

impl Connections {
    fn open(self: &Arc<Self>) -> OpenConnection {
        self.state.lock().unwrap().open += 1;
        self.changed.notify_all();
        OpenConnection(Arc::clone(self))
    }

    fn stop(&self) {
        self.state.lock().unwrap().stop = true;
        self.changed.notify_all();
    }

    /// Returns once asked to stop, or once no connection has been open for `grace`. Any
    /// change restarts the wait.
    fn wait_until_done(&self, grace: Duration) {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.stop {
                return;
            }
            if state.open > 0 {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            let (guard, wait) = self.changed.wait_timeout(state, grace).unwrap();
            state = guard;
            if wait.timed_out() && state.open == 0 {
                return;
            }
        }
    }
}

/// Closes its connection in the count when dropped, also if the handler panics.
struct OpenConnection(Arc<Connections>);

impl Drop for OpenConnection {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().open -= 1;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    /// Takes a while to fill a vault, as the model does, and counts the backfills it runs.
    #[derive(Default)]
    struct SlowScorer {
        filled: Mutex<HashSet<PathBuf>>,
        backfills: AtomicUsize,
    }

    impl ItemScorer for SlowScorer {
        fn ready(&self) -> bool {
            true
        }

        fn backfill(&self, vault: &Path) -> Result<usize> {
            self.backfills.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(200));
            self.filled.lock().unwrap().insert(vault.to_path_buf());
            Ok(1)
        }

        fn score(
            &self,
            _query: &str,
            vault: &Path,
            items: &[ItemRef],
            _kind: Kind,
        ) -> Result<Outcome> {
            if !self.filled.lock().unwrap().contains(vault) {
                return Ok(Outcome::NotReady);
            }
            Ok(Outcome::Scores(
                items.iter().map(|item| (item.id.clone(), 1.0)).collect(),
            ))
        }

        fn similar(&self, _: &[String], vault: &Path, items: &[ItemRef]) -> Result<Outcome> {
            self.score("", vault, items, Kind::Skill)
        }
    }

    fn hello(vault: &str) -> Request {
        Request::Hello {
            version: crate::VERSION.into(),
            vault: vault.into(),
        }
    }

    fn score(vault: &str) -> Request {
        Request::Score {
            query: "q".into(),
            vault: vault.into(),
            kind: Kind::Skill,
            items: vec![ItemRef {
                id: "a".into(),
                version: 1,
            }],
        }
    }

    fn backfilling(scoring: &Scoring, vault: &str) -> bool {
        scoring
            .backfilling
            .lock()
            .unwrap()
            .contains(Path::new(vault))
    }

    fn wait_until_filled(scoring: &Scoring, vault: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while backfilling(scoring, vault) {
            assert!(Instant::now() < deadline, "the backfill never ended");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn concurrent_hellos_run_one_backfill_per_vault() {
        let scorer = Arc::new(SlowScorer::default());
        let scoring = Scoring::new(scorer.clone());
        let clients = 4;
        let all_ready = Barrier::new(clients);
        thread::scope(|scope| {
            for _ in 0..clients {
                scope.spawn(|| {
                    all_ready.wait();
                    answer(hello("/a.db"), &scoring);
                    answer(hello("/b.db"), &scoring);
                });
            }
        });
        wait_until_filled(&scoring, "/a.db");
        wait_until_filled(&scoring, "/b.db");
        assert_eq!(scorer.backfills.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_score_with_a_missing_vector_starts_the_backfill_and_scores_once_it_ends() {
        let scorer = Arc::new(SlowScorer::default());
        let scoring = Scoring::new(scorer.clone());

        assert_eq!(answer(score("/a.db"), &scoring), Response::NotReady);
        // A second score while the backfill runs starts no other.
        assert!(backfilling(&scoring, "/a.db"));
        assert_eq!(answer(score("/a.db"), &scoring), Response::NotReady);
        wait_until_filled(&scoring, "/a.db");

        let scores = answer(score("/a.db"), &scoring);
        assert!(matches!(scores, Response::Scores { .. }), "{scores:?}");
        assert_eq!(scorer.backfills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_score_right_after_hello_is_answered_while_the_backfill_runs() {
        let scorer = Arc::new(SlowScorer::default());
        scorer.filled.lock().unwrap().insert("/a.db".into());
        let scoring = Scoring::new(scorer.clone());

        answer(hello("/a.db"), &scoring);
        assert!(backfilling(&scoring, "/a.db"));
        let scores = answer(score("/a.db"), &scoring);
        assert!(matches!(scores, Response::Scores { .. }), "{scores:?}");
    }

    #[test]
    fn a_similar_request_is_dispatched_as_a_score_is() {
        let scorer = Arc::new(SlowScorer::default());
        let scoring = Scoring::new(scorer.clone());
        let similar = || Request::Similar {
            texts: vec!["d".into(), "b".into()],
            vault: "/a.db".into(),
            items: vec![ItemRef {
                id: "a".into(),
                version: 1,
            }],
        };

        // A missing vector: not ready, and the vault's backfill starts.
        assert_eq!(answer(similar(), &scoring), Response::NotReady);
        assert!(backfilling(&scoring, "/a.db"));
        wait_until_filled(&scoring, "/a.db");
        assert_eq!(
            answer(similar(), &scoring),
            Response::Scores {
                scores: vec![("a".into(), 1.0)]
            }
        );
        assert_eq!(scorer.backfills.load(Ordering::SeqCst), 1);
    }

    /// Fails every backfill, by panicking or by returning an error.
    struct FailingScorer {
        panics: bool,
        backfills: AtomicUsize,
    }

    impl ItemScorer for FailingScorer {
        fn ready(&self) -> bool {
            true
        }

        fn backfill(&self, _vault: &Path) -> Result<usize> {
            self.backfills.fetch_add(1, Ordering::SeqCst);
            if self.panics {
                panic!("the embedder broke");
            }
            anyhow::bail!("no such vault")
        }

        fn score(&self, _: &str, _: &Path, _: &[ItemRef], _: Kind) -> Result<Outcome> {
            Ok(Outcome::NotReady)
        }

        fn similar(&self, _: &[String], _: &Path, _: &[ItemRef]) -> Result<Outcome> {
            Ok(Outcome::NotReady)
        }
    }

    #[test]
    fn a_failed_or_panicking_backfill_lets_the_next_one_start() {
        for panics in [false, true] {
            let scorer = Arc::new(FailingScorer {
                panics,
                backfills: AtomicUsize::new(0),
            });
            let scoring = Scoring::new(scorer.clone());
            assert_eq!(answer(score("/a.db"), &scoring), Response::NotReady);
            wait_until_filled(&scoring, "/a.db");
            // Not left marked as running: the next score starts another.
            assert_eq!(answer(score("/a.db"), &scoring), Response::NotReady);
            wait_until_filled(&scoring, "/a.db");
            assert_eq!(
                scorer.backfills.load(Ordering::SeqCst),
                2,
                "panics: {panics}"
            );
        }
    }
}
