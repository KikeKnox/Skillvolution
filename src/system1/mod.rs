//! The client of the System 1 daemon (`skillvolution-system1`) and the state it needs: whether
//! it is installed and enabled, and a connection that starts the daemon when none is running.
//! Every call that waits on the daemon has a timeout, so a stuck daemon never hangs the caller:
//! the wait happens on a thread of its own (see `bounded`).

pub mod install;
pub mod score;

use crate::config;
use anyhow::{Context, Result, anyhow, bail};
use interprocess::local_socket::{GenericFilePath, Stream, prelude::*};
use skillvolution_system1::{
    VERSION,
    paths::{socket_name, system1_dir},
    protocol::{ItemRef, Kind, Request, Response},
};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread::{self, sleep},
    time::{Duration, Instant},
};
use toml_edit::DocumentMut;

const MAX_WAIT_MS: i64 = 60_000;
const BINARY: &str = if cfg!(windows) {
    "skillvolution-system1.exe"
} else {
    "skillvolution-system1"
};
/// How often `connect_or_spawn` retries while a freshly started daemon binds its socket,
/// `wait_ready` while its model loads, and a search while the daemon fills the vault.
pub(crate) const POLL: Duration = Duration::from_millis(25);
/// What `wait_ready` leaves of its deadline: room for its last hello to come back, since a
/// request that times out costs the connection, and for the score that follows.
pub(crate) const ANSWER_TIME: Duration = Duration::from_millis(500);

/// How long each caller waits on the daemon before falling back to the lexical ranking.
#[derive(Debug, PartialEq, Eq)]
pub struct Waits {
    /// For the daemon to answer `Hello`: tells a hung daemon from a slow one.
    pub hello: Duration,
    /// For the scoring of the CLI's publish check (it once bounded the per-prompt hook, which
    /// no longer scores; the key is kept so old configs load).
    pub hook_score: Duration,
    /// For the MCP search, connecting and scoring.
    pub search: Duration,
    /// For `compare_candidate` and the publish check, which may wait for a cold daemon to
    /// load its model: a wrong lexical answer there publishes duplicates.
    pub compare: Duration,
}

/// Where `install` puts the daemon binary: `~/.skillvolution/system1/bin/`.
pub fn binary_path() -> Result<PathBuf> {
    Ok(system1_dir()?.join("bin").join(BINARY))
}

/// The waits from `[system1]` in the global config.
pub fn waits() -> Result<Waits> {
    waits_at(&config::config_path()?)
}

/// The waits from the config at `path`; absent keys take their defaults. Parsed here and not in
/// `config::load`, so that a bad wait only turns System 1 off and never breaks another command.
pub fn waits_at(path: &Path) -> Result<Waits> {
    waits_in(&read_config(path)?, path)
}

/// The config at `path`; a missing file is an empty one.
fn read_config(path: &Path) -> Result<DocumentMut> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    text.parse()
        .with_context(|| format!("parse {}", path.display()))
}

/// The waits from `doc`, the config at `path`.
fn waits_in(doc: &DocumentMut, path: &Path) -> Result<Waits> {
    let wait = |key: &str, default_ms: u64| -> Result<Duration> {
        let Some(item) = doc.get("system1").and_then(|table| table.get(key)) else {
            return Ok(Duration::from_millis(default_ms));
        };
        item.as_integer()
            .filter(|ms| (1..=MAX_WAIT_MS).contains(ms))
            .map(|ms| Duration::from_millis(ms as u64))
            .ok_or_else(|| {
                anyhow!(
                    "`system1.{key}` in {} must be an integer from 1 to {MAX_WAIT_MS}",
                    path.display()
                )
            })
    };
    Ok(Waits {
        hello: wait("hello_wait_ms", 200)?,
        // The p99 of a worst-case text (8 lines of 512 tokens) on the reference laptop,
        // 2148 ms, times 1.5, rounded up to 50 ms.
        hook_score: wait("hook_score_wait_ms", 3250)?,
        search: wait("search_wait_ms", 2000)?,
        compare: wait("compare_wait_ms", 30_000)?,
    })
}

/// Whether the config enables System 1 with valid waits and its binary is there. A config
/// that cannot be read counts as disabled: callers fall back to the lexical ranking.
pub fn is_enabled() -> bool {
    enabled_waits().is_some()
}

/// The waits when `is_enabled`, else `None`, from one read of the config.
pub fn enabled_waits() -> Option<Waits> {
    let path = config::config_path().ok()?;
    let doc = read_config(&path).ok()?;
    let installed = binary_path().is_ok_and(|binary| binary.exists());
    if !config::system1_enabled(&doc, &path).ok()? || !installed {
        return None;
    }
    waits_in(&doc, &path).ok()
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
pub fn status(vault: &Path) -> Result<()> {
    let installed = binary_path()?.exists();
    let enabled = config::load(&config::config_path()?)?.system1_enabled;
    println!("installed: {}", yes_no(installed));
    println!("enabled: {}", yes_no(enabled));
    if let Err(err) = waits() {
        println!("waits: invalid, System 1 is off until fixed ({err:#})");
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let Ok(stream) = open_stream(deadline) else {
        println!("daemon: not running");
        println!("model verified: unknown (daemon not running)");
        println!("version: {VERSION}");
        return Ok(());
    };
    match Client::handshake(stream, vault, deadline) {
        Ok(client) => {
            println!("daemon: running");
            // The daemon is ready only once its model passed verification.
            println!("model verified: {}", yes_no(client.ready()));
        }
        // For instance a daemon of another version: searches stay lexical until `system1 install`
        // replaces it.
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
    /// The absolute path of the vault this client scores, as the daemon gets it.
    vault: String,
    ready: bool,
}

impl Client {
    /// Connects to a running daemon to score the items of `vault`. Fails if none answers
    /// within `timeout` or if its version differs from this binary's.
    pub fn connect(vault: &Path, timeout: Duration) -> Result<Client> {
        let deadline = Instant::now() + timeout;
        Self::handshake(open_stream(deadline)?, vault, deadline)
    }

    /// Like `connect`, but starts the daemon first when nothing listens. `timeout` covers the
    /// start too.
    pub fn connect_or_spawn(vault: &Path, timeout: Duration) -> Result<Client> {
        let deadline = Instant::now() + timeout;
        if let Ok(stream) = open_stream(deadline) {
            return Self::handshake(stream, vault, deadline);
        }
        spawn_daemon()?;
        loop {
            match open_stream(deadline) {
                Ok(stream) => return Self::handshake(stream, vault, deadline),
                Err(err) if Instant::now() >= deadline => {
                    return Err(err).context("the System 1 daemon did not start in time");
                }
                Err(_) => sleep(POLL),
            }
        }
    }

    fn new(stream: Stream, vault: String) -> Client {
        Client {
            stream: Some(BufReader::new(stream)),
            vault,
            ready: false,
        }
    }

    fn handshake(stream: Stream, vault: &Path, deadline: Instant) -> Result<Client> {
        // The daemon serves clients from other directories: a relative path would not do.
        let vault = std::path::absolute(vault)?
            .to_str()
            .context("the vault path is not valid UTF-8")?
            .to_owned();
        let mut client = Client::new(stream, vault);
        client.ready = client.hello(deadline)?;
        Ok(client)
    }

    /// Says hello and returns whether the daemon's model is loaded. The daemon also starts
    /// filling the vault's missing vectors.
    fn hello(&mut self, deadline: Instant) -> Result<bool> {
        let hello = Request::Hello {
            version: VERSION.into(),
            vault: self.vault.clone(),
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

    /// Scores `items` of the vault against `query` with the head of `kind`. Whatever the
    /// daemon answers, the connection stays usable; an `Err` means it did not answer.
    pub fn score(
        &mut self,
        query: &str,
        items: &[ItemRef],
        kind: Kind,
        timeout: Duration,
    ) -> Result<Scored> {
        let request = Request::Score {
            query: query.into(),
            vault: self.vault.clone(),
            kind,
            items: items.to_vec(),
        };
        self.scored(&request, timeout)
    }

    /// How much the candidate with `texts` (its `item_texts`) resembles each of `items` of the
    /// vault; answered as `score` is. The daemon only embeds the texts.
    pub fn similar(
        &mut self,
        texts: &[String],
        items: &[ItemRef],
        timeout: Duration,
    ) -> Result<Scored> {
        let request = Request::Similar {
            texts: texts.to_vec(),
            vault: self.vault.clone(),
            items: items.to_vec(),
        };
        self.scored(&request, timeout)
    }

    fn scored(&mut self, request: &Request, timeout: Duration) -> Result<Scored> {
        match self.ask(request, Instant::now() + timeout)? {
            Response::Scores { scores } => Ok(Scored::Scores(scores)),
            Response::NotReady => Ok(Scored::NotReady),
            Response::Error { .. } => Ok(Scored::Refused),
            other => bail!("unexpected answer: {other:?}"),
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

/// The daemon's answer to a score.
#[derive(Debug, PartialEq)]
pub enum Scored {
    /// `(id, score)` per distinct id, in order of first appearance.
    Scores(Vec<(String, f32)>),
    /// It is still filling the vault's vectors: asking again soon can work.
    NotReady,
    /// It cannot score this (model not loaded, vault refused): asking again will not help.
    Refused,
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
    // Shutdown names no vault.
    match Client::new(stream, String::new()).ask(&Request::Shutdown, deadline)? {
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

/// Which daemon serves the socket now, if any, as its process id. The inode of the socket
/// file would not do alone: ext4 gives a socket recreated in the same directory the inode the
/// old one freed, so a daemon a search starts as soon as the old one exits would pass for it.
/// Only where the system does not tell a peer's process id (macOS) is the inode the identity:
/// APFS does not hand a freed inode number out again.
fn serving_daemon(deadline: Instant) -> Result<Option<u64>> {
    let Ok(stream) = bounded(deadline, connect_socket)? else {
        return Ok(None);
    };
    if let Some(pid) = stream.peer_creds()?.pid() {
        return Ok(u64::try_from(pid).ok());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(std::fs::metadata(socket_name()?)
            .ok()
            .map(|file| file.ino()))
    }
    #[cfg(windows)]
    Ok(None)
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
    // Its own directory, so the daemon does not pin the folder of the first project (on
    // Windows a running process keeps its working directory from being removed).
    command
        .arg("serve")
        .current_dir(system1_dir()?)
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
