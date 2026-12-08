//! The System 1 daemon: one per user, on a local socket. It lives while a client is connected
//! and exits `grace` after the last one leaves. Queries live only in memory.

use crate::{
    paths,
    protocol::{ItemRef, ItemText, Request, Response},
};
use anyhow::{Context, Result};
use interprocess::local_socket::{
    GenericFilePath, Listener, ListenerOptions, Name, Stream, prelude::*,
};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

/// How long a start waits for an existing daemon to answer before taking its socket. A daemon
/// that has just bound may not accept yet, so one failed attempt is not enough.
#[cfg(unix)]
const PROBE_TIME: Duration = Duration::from_millis(500);
#[cfg(unix)]
const PROBE_INTERVAL: Duration = Duration::from_millis(25);

/// What the daemon scores with: the real model, or a fake one in tests.
pub trait ItemScorer: Send + Sync {
    fn ready(&self) -> bool;
    /// The hashes among `items` whose text the scorer does not have yet.
    fn missing(&self, items: &[ItemRef]) -> Vec<String>;
    fn add_texts(&self, texts: Vec<ItemText>);
    /// `(id, score)` for each item, in order.
    fn score(&self, query: &str, items: &[ItemRef]) -> Result<Vec<(String, f32)>>;
}

/// Serves until no client has been connected for `grace`, or a client sends `Shutdown`. Returns at once if another daemon
/// already answers on the socket.
pub fn serve(scorer: Box<dyn ItemScorer>, grace: Duration) -> Result<()> {
    let socket = paths::socket_name()?;
    #[cfg(unix)]
    std::fs::create_dir_all(paths::system1_dir()?)?;
    let Some(listener) = bind(&socket)? else {
        println!("already running");
        return Ok(());
    };

    let scorer: Arc<dyn ItemScorer> = scorer.into();
    let connections = Arc::new(Connections::default());
    let accepted = Arc::clone(&connections);
    thread::spawn(move || accept(&listener, &scorer, &accepted));
    connections.wait_until_done(grace);

    // So the next start binds at once instead of first probing a stale file.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

/// Takes the pipe, or returns `None` when a live daemon already holds it. The listener claims
/// the pipe's first instance, so creating it fails only while another daemon has it, and a
/// pipe never outlives its process: there is nothing stale to clear, and no need to probe
/// (named pipes have no I/O timeouts to bound a probe with).
#[cfg(windows)]
fn bind(socket: &Path) -> Result<Option<Listener>> {
    match listen(socket) {
        Ok(listener) => Ok(Some(listener)),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok(None),
        Err(err) => Err(err).with_context(|| format!("listen on {}", socket.display())),
    }
}

/// Takes the socket, or returns `None` when a live daemon already holds it.
#[cfg(unix)]
fn bind(socket: &Path) -> Result<Option<Listener>> {
    if let Ok(listener) = listen(socket) {
        return Ok(Some(listener));
    }
    if answers_hello(socket) {
        return Ok(None);
    }
    // Nobody answers: the socket file of a daemon that died without removing it. If removing
    // fails, the second `listen` reports why.
    let _ = std::fs::remove_file(socket);
    match listen(socket) {
        Ok(listener) => Ok(Some(listener)),
        // Another start cleared the stale file and took the socket first.
        Err(_) if answers_hello(socket) => Ok(None),
        Err(err) => Err(err).with_context(|| format!("listen on {}", socket.display())),
    }
}

fn name(socket: &Path) -> std::io::Result<Name<'_>> {
    socket.as_os_str().to_fs_name::<GenericFilePath>()
}

fn listen(socket: &Path) -> std::io::Result<Listener> {
    ListenerOptions::new().name(name(socket)?).create_sync()
}

#[cfg(unix)]
fn answers_hello(socket: &Path) -> bool {
    let deadline = std::time::Instant::now() + PROBE_TIME;
    loop {
        if hello(socket).is_ok() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        thread::sleep(PROBE_INTERVAL);
    }
}

#[cfg(unix)]
fn hello(socket: &Path) -> Result<()> {
    let stream = Stream::connect(name(socket)?)?;
    stream.set_recv_timeout(Some(PROBE_TIME))?;
    send(
        &stream,
        &Request::Hello {
            version: crate::VERSION.into(),
        },
    )?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    match serde_json::from_str(&line)? {
        Response::Welcome { .. } => Ok(()),
        other => anyhow::bail!("unexpected answer to hello: {other:?}"),
    }
}

fn send(mut stream: &Stream, message: &impl serde::Serialize) -> Result<()> {
    let mut line = serde_json::to_string(message)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    Ok(())
}

fn accept(listener: &Listener, scorer: &Arc<dyn ItemScorer>, connections: &Arc<Connections>) {
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("accept: {err}");
                continue;
            }
        };
        // Counted before the thread starts, so the grace period cannot end in between.
        let open = connections.open();
        let connections = Arc::clone(connections);
        let scorer = Arc::clone(scorer);
        thread::spawn(move || {
            let _open = open;
            // A broken connection only ends that client's session.
            let _ = handle(&stream, scorer.as_ref(), &connections);
        });
    }
}

fn handle(stream: &Stream, scorer: &dyn ItemScorer, connections: &Connections) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let mut pending = None;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 {
        let response = match serde_json::from_str(&line) {
            Ok(request) => answer(request, scorer, &mut pending),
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
type Pending = Option<(String, Vec<ItemRef>)>;

fn answer(request: Request, scorer: &dyn ItemScorer, pending: &mut Pending) -> Response {
    match request {
        Request::Hello { .. } => Response::Welcome {
            version: crate::VERSION.into(),
            ready: scorer.ready(),
        },
        Request::Shutdown => Response::Bye,
        Request::Score { query, items } => score(query, items, scorer, pending),
        Request::Texts { texts } => {
            scorer.add_texts(texts);
            match pending.take() {
                Some((query, items)) => score(query, items, scorer, pending),
                None => Response::Error {
                    message: "texts without a pending score".into(),
                },
            }
        }
    }
}

fn score(
    query: String,
    items: Vec<ItemRef>,
    scorer: &dyn ItemScorer,
    pending: &mut Pending,
) -> Response {
    let hashes = scorer.missing(&items);
    if !hashes.is_empty() {
        *pending = Some((query, items));
        return Response::NeedTexts { hashes };
    }
    match scorer.score(&query, &items) {
        Ok(scores) => Response::Scores { scores },
        Err(err) => Response::Error {
            message: format!("{err:#}"),
        },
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
