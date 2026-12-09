//! The System 1 daemon: one per user, on a local socket. It lives while a client is connected
//! and exits `grace` after the last one leaves. Queries live only in memory.

use crate::{
    paths,
    protocol::{ItemRef, ItemText, Kind, Request, Response},
};
use anyhow::{Context, Result};
use interprocess::local_socket::{
    GenericFilePath, Listener, ListenerOptions, Name, Stream, prelude::*,
};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Write},
    path::Path,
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
    /// The hashes among `items` whose text the scorer does not have yet.
    fn missing(&self, items: &[ItemRef]) -> Vec<String>;
    fn add_texts(&self, texts: Vec<ItemText>);
    /// `(id, score)` for each distinct item id, in order of first appearance, from the head of
    /// `kind`. An item may come as several refs with the same id, one per text: it scores as
    /// the best of them.
    fn score(&self, query: &str, items: &[ItemRef], kind: Kind) -> Result<Vec<(String, f32)>>;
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

    let scoring = Arc::new(Scoring::new(scorer));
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
    let mut pending = None;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 {
        let response = match serde_json::from_str(&line) {
            Ok(request) => answer(request, scoring, &mut pending),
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

/// A `Score` waiting for the texts it asked for.
type Pending = Option<(String, Vec<ItemRef>, Kind)>;

fn answer(request: Request, scoring: &Scoring, pending: &mut Pending) -> Response {
    match request {
        Request::Hello { .. } => Response::Welcome {
            version: crate::VERSION.into(),
            ready: scoring.scorer.ready(),
        },
        Request::Shutdown => Response::Bye,
        Request::Score { query, items, kind } => {
            let hashes = scoring.missing(&items);
            if !hashes.is_empty() {
                *pending = Some((query, items, kind));
                return Response::NeedTexts { hashes };
            }
            scores(scoring.scorer.score(&query, &items, kind))
        }
        Request::Texts { texts } => {
            let Some((query, items, kind)) = pending.take() else {
                return Response::Error {
                    message: "texts without a pending score".into(),
                };
            };
            scoring.add_texts(texts, &items);
            // An error if another connection is still embedding some of these texts.
            scores(scoring.scorer.score(&query, &items, kind))
        }
    }
}

fn scores(scores: Result<Vec<(String, f32)>>) -> Response {
    match scores {
        Ok(scores) => Response::Scores { scores },
        Err(err) => Response::Error {
            message: format!("{err:#}"),
        },
    }
}

/// The scorer, shared by every connection, and the hashes whose texts one of them is
/// embedding now. Embedding a vault takes longer than a client waits, so a client that gave
/// up sends the same texts again with its next search: those are neither asked for nor
/// embedded twice.
struct Scoring {
    scorer: Box<dyn ItemScorer>,
    embedding: Mutex<HashSet<String>>,
}

impl Scoring {
    fn new(scorer: Box<dyn ItemScorer>) -> Self {
        Scoring {
            scorer,
            embedding: Mutex::default(),
        }
    }

    /// The hashes of `items` that the scorer lacks and nobody is embedding.
    fn missing(&self, items: &[ItemRef]) -> Vec<String> {
        let embedding = self.embedding.lock().unwrap();
        let mut missing = self.scorer.missing(items);
        missing.retain(|hash| !embedding.contains(hash));
        missing
    }

    /// Embeds those of `texts` that some of `items` still lack and nobody else is embedding.
    fn add_texts(&self, texts: Vec<ItemText>, items: &[ItemRef]) {
        let claimed: Vec<ItemText> = {
            let mut embedding = self.embedding.lock().unwrap();
            let missing: HashSet<String> = self.scorer.missing(items).into_iter().collect();
            texts
                .into_iter()
                .filter(|text| missing.contains(&text.hash) && embedding.insert(text.hash.clone()))
                .collect()
        };
        if claimed.is_empty() {
            return;
        }
        let hashes: Vec<String> = claimed.iter().map(|text| text.hash.clone()).collect();
        self.scorer.add_texts(claimed);
        let mut embedding = self.embedding.lock().unwrap();
        for hash in &hashes {
            embedding.remove(hash);
        }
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
        collections::HashMap,
        sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        },
    };

    /// Takes a while to embed, as the model does, and counts the texts it embeds.
    struct SlowScorer {
        texts: Mutex<HashMap<String, String>>,
        embedded: Arc<AtomicUsize>,
    }

    impl ItemScorer for SlowScorer {
        fn ready(&self) -> bool {
            true
        }

        fn missing(&self, items: &[ItemRef]) -> Vec<String> {
            let texts = self.texts.lock().unwrap();
            items
                .iter()
                .filter(|item| !texts.contains_key(&item.hash))
                .map(|item| item.hash.clone())
                .collect()
        }

        fn add_texts(&self, texts: Vec<ItemText>) {
            self.embedded.fetch_add(texts.len(), Ordering::SeqCst);
            thread::sleep(Duration::from_millis(200));
            let mut known = self.texts.lock().unwrap();
            known.extend(texts.into_iter().map(|text| (text.hash, text.text)));
        }

        fn score(
            &self,
            _query: &str,
            items: &[ItemRef],
            _kind: Kind,
        ) -> Result<Vec<(String, f32)>> {
            let texts = self.texts.lock().unwrap();
            items
                .iter()
                .map(|item| match texts.get(&item.hash) {
                    Some(_) => Ok((item.id.clone(), 1.0)),
                    None => anyhow::bail!("no vector for {}", item.id),
                })
                .collect()
        }
    }

    #[test]
    fn concurrent_scores_with_an_empty_cache_embed_each_text_once() {
        let embedded = Arc::new(AtomicUsize::new(0));
        let scoring = Scoring::new(Box::new(SlowScorer {
            texts: Mutex::default(),
            embedded: Arc::clone(&embedded),
        }));
        let items: Vec<ItemRef> = ["a", "b"]
            .iter()
            .map(|id| ItemRef {
                id: (*id).into(),
                version: 1,
                hash: format!("hash-{id}"),
            })
            .collect();
        let score = Request::Score {
            query: "q".into(),
            items: items.clone(),
            kind: Kind::Skill,
        };
        let texts: Vec<ItemText> = items
            .iter()
            .map(|item| ItemText {
                hash: item.hash.clone(),
                text: item.id.clone(),
            })
            .collect();

        let clients = 4;
        let all_asked = Barrier::new(clients);
        thread::scope(|scope| {
            for _ in 0..clients {
                scope.spawn(|| {
                    let mut pending = None;
                    let asked = answer(score.clone(), &scoring, &mut pending);
                    assert!(matches!(asked, Response::NeedTexts { .. }), "{asked:?}");
                    all_asked.wait();
                    let texts = Request::Texts {
                        texts: texts.clone(),
                    };
                    answer(texts, &scoring, &mut pending);
                });
            }
        });

        assert_eq!(embedded.load(Ordering::SeqCst), items.len());
        let scores = answer(score, &scoring, &mut None);
        assert!(matches!(scores, Response::Scores { .. }), "{scores:?}");
    }

    #[test]
    fn a_score_while_its_texts_are_embedded_elsewhere_fails_without_asking_for_them() {
        let embedded = Arc::new(AtomicUsize::new(0));
        let scoring = Scoring::new(Box::new(SlowScorer {
            texts: Mutex::default(),
            embedded: Arc::clone(&embedded),
        }));
        let item = ItemRef {
            id: "a".into(),
            version: 1,
            hash: "hash-a".into(),
        };
        let score = Request::Score {
            query: "q".into(),
            items: vec![item.clone()],
            kind: Kind::Skill,
        };

        thread::scope(|scope| {
            scope.spawn(|| {
                let mut pending = None;
                answer(score.clone(), &scoring, &mut pending);
                let texts = vec![ItemText {
                    hash: item.hash.clone(),
                    text: "a".into(),
                }];
                answer(Request::Texts { texts }, &scoring, &mut pending);
            });
            while embedded.load(Ordering::SeqCst) == 0 {
                thread::sleep(Duration::from_millis(5));
            }
            let busy = answer(score.clone(), &scoring, &mut None);
            assert!(matches!(busy, Response::Error { .. }), "{busy:?}");
        });
        assert_eq!(embedded.load(Ordering::SeqCst), 1);
    }
}
