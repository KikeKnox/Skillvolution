//! The client of the System 1 daemon (`skillvolution-system1`) and the state it needs: whether
//! it is installed and enabled, and a connection that starts the daemon when none is running.
//! Every call that waits on the daemon has a timeout, so a stuck daemon never hangs the caller:
//! the wait happens on a thread of its own (see `bounded`).

pub mod install;

use crate::config;
use anyhow::{Context, Result, anyhow, bail};
use interprocess::local_socket::{GenericFilePath, Stream, prelude::*};
use skillvolution_system1::{
    VERSION,
    paths::{socket_name, system1_dir},
    protocol::{ItemRef, ItemText, Kind, Request, Response},
};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread::{self, sleep},
    time::{Duration, Instant},
};

const BINARY: &str = if cfg!(windows) {
    "skillvolution-system1.exe"
} else {
    "skillvolution-system1"
};
/// How often `connect_or_spawn` retries while a freshly started daemon binds its socket, and
/// `wait_ready` while its model loads.
const POLL: Duration = Duration::from_millis(25);
/// What `wait_ready` leaves of its deadline: room for its last hello to come back, since a
/// request that times out costs the connection, and for the score that follows.
const ANSWER_TIME: Duration = Duration::from_millis(500);

/// Where `install` puts the daemon binary: `~/.skillvolution/system1/bin/`.
pub fn binary_path() -> Result<PathBuf> {
    Ok(system1_dir()?.join("bin").join(BINARY))
}

/// Whether the config enables System 1 and its binary is there. A config that cannot be
/// read counts as disabled: callers fall back to the lexical ranking.
pub fn is_enabled() -> bool {
    let enabled = config::config_path()
        .and_then(|path| config::load(&path))
        .is_ok_and(|config| config.system1_enabled);
    enabled && binary_path().is_ok_and(|path| path.exists())
}

/// `enable`: turns System 1 on again after `disable`.
pub fn enable() -> Result<()> {
    if !binary_path()?.exists() {
        bail!("System 1 is not installed; run `skillvolution system1 install`");
    }
    config::set_system1_enabled(&config::config_path()?, true)
}

/// `disable`: turns System 1 off and keeps its files.
pub fn disable() -> Result<()> {
    config::set_system1_enabled(&config::config_path()?, false)
}

/// `status`: prints what is installed and running. Never starts the daemon.
pub fn status() -> Result<()> {
    let installed = binary_path()?.exists();
    let enabled = config::load(&config::config_path()?)?.system1_enabled;
    println!("installed: {}", yes_no(installed));
    println!("enabled: {}", yes_no(enabled));
    let deadline = Instant::now() + Duration::from_secs(2);
    let Ok(stream) = open_stream(deadline) else {
        println!("daemon: not running");
        println!("model verified: unknown (daemon not running)");
        println!("version: {VERSION}");
        return Ok(());
    };
    match Client::handshake(stream, deadline) {
        Ok(client) => {
            println!("daemon: running");
            // The daemon is ready only once its model passed verification.
            println!("model verified: {}", yes_no(client.ready()));
        }
        // For instance a daemon of another version, which the next search replaces.
        Err(err) => {
            println!("daemon: running, unusable ({err:#})");
            println!("model verified: unknown");
        }
    }
    println!("version: {VERSION}");
    Ok(())
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// A connection to the daemon. After an error the connection is in an unknown state: drop it
/// and connect again.
pub struct Client {
    /// `None` after a request timed out: the thread that waits for its answer has the stream.
    stream: Option<BufReader<Stream>>,
    ready: bool,
}

impl Client {
    /// Connects to a running daemon. Fails if none answers within `timeout` or if its version
    /// differs from this binary's.
    pub fn connect(timeout: Duration) -> Result<Client> {
        let deadline = Instant::now() + timeout;
        Self::handshake(open_stream(deadline)?, deadline)
    }

    /// Like `connect`, but starts the daemon first when nothing listens. `timeout` covers the
    /// start too.
    pub fn connect_or_spawn(timeout: Duration) -> Result<Client> {
        let deadline = Instant::now() + timeout;
        if let Ok(stream) = open_stream(deadline) {
            return Self::handshake(stream, deadline);
        }
        spawn_daemon()?;
        loop {
            match open_stream(deadline) {
                Ok(stream) => return Self::handshake(stream, deadline),
                Err(err) if Instant::now() >= deadline => {
                    return Err(err).context("the System 1 daemon did not start in time");
                }
                Err(_) => sleep(POLL),
            }
        }
    }

    fn new(stream: Stream) -> Client {
        Client {
            stream: Some(BufReader::new(stream)),
            ready: false,
        }
    }

    fn handshake(stream: Stream, deadline: Instant) -> Result<Client> {
        let mut client = Client::new(stream);
        client.ready = client.hello(deadline)?;
        Ok(client)
    }

    /// Says hello and returns whether the daemon's model is loaded.
    fn hello(&mut self, deadline: Instant) -> Result<bool> {
        let hello = Request::Hello {
            version: VERSION.into(),
        };
        match self.ask(&hello, deadline)? {
            Response::Welcome { version, ready } if version == VERSION => Ok(ready),
            Response::Welcome { version, .. } => {
                bail!("the System 1 daemon is v{version} but this is v{VERSION}")
            }
            other => bail!("unexpected answer to hello: {other:?}"),
        }
    }

    /// Whether the daemon's model is loaded, as of the last hello.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Whether the daemon's model is loaded, asking again every `POLL` while it loads, until
    /// `ANSWER_TIME` before `deadline`. A loaded model stays loaded, so from then on this costs
    /// no round trip.
    pub fn wait_ready(&mut self, deadline: Instant) -> Result<bool> {
        while !self.ready {
            if Instant::now() + POLL + ANSWER_TIME >= deadline {
                return Ok(false);
            }
            sleep(POLL);
            self.ready = self.hello(deadline)?;
        }
        Ok(true)
    }

    /// Scores `items` against `query` with the head of `kind`: one `(id, score)` per distinct
    /// id, in order of first appearance among the refs. Each item comes with its text, which
    /// is sent only if the daemon does not have it yet. `timeout` covers the whole call. `None` when the daemon answered but cannot score now (its model is not
    /// loaded, or other texts are still being embedded): the connection stays usable.
    pub fn score(
        &mut self,
        query: &str,
        items: &[(ItemRef, String)],
        kind: Kind,
        timeout: Duration,
    ) -> Result<Option<Vec<(String, f32)>>> {
        let deadline = Instant::now() + timeout;
        let refs = items.iter().map(|(item, _)| item.clone()).collect();
        let request = Request::Score {
            query: query.into(),
            items: refs,
            kind,
        };
        let mut response = self.ask(&request, deadline)?;
        if let Response::NeedTexts { hashes } = response {
            let texts = texts_for(&hashes, items)?;
            response = self.ask(&Request::Texts { texts }, deadline)?;
        }
        match response {
            Response::Scores { scores } => Ok(Some(scores)),
            Response::Error { .. } => Ok(None),
            other => bail!("unexpected answer to score: {other:?}"),
        }
    }

    /// One request, one response, both bounded by `deadline`.
    fn ask(&mut self, request: &Request, deadline: Instant) -> Result<Response> {
        let mut stream = self
            .stream
            .take()
            .context("an earlier request to the System 1 daemon timed out")?;
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        let (stream, response) = bounded(deadline, move || {
            let response = exchange(&mut stream, &line);
            (stream, response)
        })?;
        self.stream = Some(stream);
        response
    }
}

/// Sends `line` and reads the one-line answer.
fn exchange(stream: &mut BufReader<Stream>, line: &str) -> Result<Response> {
    stream
        .get_mut()
        .write_all(line.as_bytes())
        .context("send to the System 1 daemon")?;
    let mut answer = String::new();
    let read = stream
        .read_line(&mut answer)
        .context("read from the System 1 daemon")?;
    if read == 0 {
        bail!("the System 1 daemon closed the connection");
    }
    serde_json::from_str(&answer).context("parse the System 1 daemon's answer")
}

/// Runs `work` on a thread of its own and waits for it until `deadline`. Socket timeouts
/// would not do: named pipes on Windows support neither I/O nor connect timeouts. After a
/// timeout the thread is left behind; it ends when the daemon answers or goes away.
fn bounded<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let timed_out = || anyhow!("timed out talking to the System 1 daemon");
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(timed_out)?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver.recv_timeout(left).map_err(|_| timed_out())
}

/// Asks a running daemon to exit and waits until it let go of its socket. Returns whether one
/// was running. No version check: this must also stop a daemon left over from another version.
pub fn shutdown_daemon(timeout: Duration) -> Result<bool> {
    let deadline = Instant::now() + timeout;
    // A connection that fails means nothing listens; one that times out, a stuck daemon.
    let Ok(stream) = bounded(deadline, connect_socket)? else {
        return Ok(false);
    };
    let daemon = serving_daemon(deadline)?;
    match Client::new(stream).ask(&Request::Shutdown, deadline)? {
        Response::Bye => {}
        other => bail!("unexpected answer to shutdown: {other:?}"),
    }
    // A search may already have started another daemon: wait for this one only.
    while daemon.is_some() && serving_daemon(deadline)? == daemon {
        if Instant::now() >= deadline {
            bail!("the System 1 daemon did not exit in time");
        }
        sleep(POLL);
    }
    Ok(true)
}

/// Which daemon serves the socket now, if any, as the inode of its socket file (a daemon
/// removes the file before it exits).
#[cfg(unix)]
fn serving_daemon(_deadline: Instant) -> Result<Option<u64>> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(socket_name()?)
        .ok()
        .map(|file| file.ino()))
}

/// Which daemon serves the pipe now, if any, as its process id.
#[cfg(windows)]
fn serving_daemon(deadline: Instant) -> Result<Option<u64>> {
    let Ok(stream) = bounded(deadline, connect_socket)? else {
        return Ok(None);
    };
    Ok(stream.peer_creds()?.pid().map(u64::from))
}

fn texts_for(hashes: &[String], items: &[(ItemRef, String)]) -> Result<Vec<ItemText>> {
    let by_hash: HashMap<&str, &str> = items
        .iter()
        .map(|(item, text)| (item.hash.as_str(), text.as_str()))
        .collect();
    hashes
        .iter()
        .map(|hash| match by_hash.get(hash.as_str()) {
            Some(text) => Ok(ItemText {
                hash: hash.clone(),
                text: (*text).into(),
            }),
            None => bail!("the System 1 daemon asked for an unknown text ({hash})"),
        })
        .collect()
}

/// Connects to the daemon's socket, waiting at most until `deadline`.
fn open_stream(deadline: Instant) -> Result<Stream> {
    bounded(deadline, connect_socket)?
}

/// Connects to the daemon's socket; can wait forever on Windows (see `bounded`).
fn connect_socket() -> Result<Stream> {
    let socket = socket_name()?;
    let name = socket.as_os_str().to_fs_name::<GenericFilePath>()?;
    let stream = Stream::connect(name).context("connect to the System 1 daemon")?;
    #[cfg(windows)]
    check_pipe_server(&stream)?;
    Ok(stream)
}

/// Fails unless the pipe's server runs as this user. Pipe names are machine-wide, so another
/// user could create this one first and read the queries sent to it. (On Unix the socket is
/// a file in this user's home.)
#[cfg(windows)]
fn check_pipe_server(stream: &Stream) -> Result<()> {
    let server = stream
        .peer_creds()?
        .pid()
        .context("the System 1 pipe has no server process")?;
    if process_user(server)? != process_user(std::process::id())? {
        bail!("the System 1 pipe is served by another user");
    }
    Ok(())
}

/// The SID of the user that process `pid` runs as, as bytes.
#[cfg(windows)]
fn process_user(pid: u32) -> Result<Vec<u8>> {
    use std::io::Error;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    // SAFETY: every handle is checked before use and closed once; `buffer` is aligned for
    // `TOKEN_USER` and outlives the SID it holds, which is copied out before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(Error::last_os_error()).context("open the System 1 pipe's server");
        }
        let mut token = std::ptr::null_mut();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        CloseHandle(process);
        if opened == 0 {
            return Err(Error::last_os_error()).context("open the server's token");
        }
        // TOKEN_USER plus a SID of at most 68 bytes.
        let mut buffer = [0u64; 32];
        let mut len = 0;
        let read = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut len,
        );
        CloseHandle(token);
        if read == 0 {
            return Err(Error::last_os_error()).context("read the server's user");
        }
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let sid = std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize);
        Ok(sid.to_vec())
    }
}

/// Starts `skillvolution-system1 serve` in its own session, with no stdio, so it outlives
/// this process and the terminal. If another start wins the race, `serve` exits by itself.
fn spawn_daemon() -> Result<()> {
    let mut command = Command::new(binary_path()?);
    command
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            DETACHED_PROCESS | CREATE_NO_WINDOW,
        );
        stop_inheriting_stdio();
    }
    let mut child = command
        .spawn()
        .context("start the System 1 daemon; is it installed?")?;
    // Reaped when it exits; otherwise it would stay a zombie while this process lives.
    thread::spawn(move || child.wait());
    Ok(())
}

/// Makes this process's standard handles non-inheritable. Windows hands a child every
/// inheritable handle, not only its stdio: the daemon would hold this MCP server's stdout pipe
/// open, and the client would not see the server exit while the daemon lives. A child started
/// later with inherited stdio still gets it, as std duplicates those handles for the child.
#[cfg(windows)]
fn stop_inheriting_stdio() {
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    };
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain calls on this process's own standard handles; a missing or invalid
        // handle only makes `SetHandleInformation` fail, which changes nothing.
        unsafe {
            SetHandleInformation(GetStdHandle(id), HANDLE_FLAG_INHERIT, 0);
        }
    }
}
