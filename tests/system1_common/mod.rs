//! Shared by the System 1 tests: a private HOME, the workspace-built daemon binary, and
//! cleanup of the daemons a test started. Nothing here touches the real `~/.skillvolution`.

#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, MutexGuard, OnceLock},
};
use tempfile::TempDir;

/// `env!("CARGO_BIN_EXE_*")` only exists for binaries of the package under test, and the
/// daemon belongs to another package. So the first caller builds it into the target
/// directory this test run already uses (a no-op when `cargo test --workspace` built it).
pub fn daemon_binary() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        // The test exe sits in <target>/<profile>/deps/ or, since cargo 1.100, deeper in
        // <target>/<profile>/build/<pkg>/<hash>/: the profile is the nearest ancestor so named.
        let profile_dir = exe
            .ancestors()
            .find(|dir| {
                matches!(
                    dir.file_name().and_then(|n| n.to_str()),
                    Some("debug" | "release")
                )
            })
            .expect("test executable is not under a debug or release directory");
        let target_dir = profile_dir.parent().unwrap();
        let mut build = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
        build
            .args(["build", "--quiet", "-p", "skillvolution-system1"])
            .args(["--bin", "skillvolution-system1"])
            .arg("--target-dir")
            .arg(target_dir);
        if profile_dir.file_name().unwrap() == "release" {
            build.arg("--release");
        }
        assert!(build.status().unwrap().success(), "cannot build the daemon");
        let binary = profile_dir.join(format!(
            "skillvolution-system1{}",
            std::env::consts::EXE_SUFFIX
        ));
        assert!(binary.exists(), "{} was not built", binary.display());
        binary
    })
}

/// A private HOME with the fake scorer. On Windows the pipe is named after the user, so each
/// home gets its own.
pub struct Home {
    pub dir: TempDir,
    user: String,
}

impl Home {
    pub fn new() -> Home {
        let dir = TempDir::new().unwrap();
        let user = format!("s1-{}", dir.path().file_name().unwrap().to_string_lossy());
        Home { dir, user }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn system1_dir(&self) -> PathBuf {
        self.path().join(".skillvolution/system1")
    }

    /// Sets the environment every System 1 process of this test sees.
    pub fn isolate<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        command
            .env("HOME", self.path())
            .env("USERNAME", &self.user)
            .env_remove("USERPROFILE")
            .env_remove("XDG_DATA_HOME")
            .env_remove("LOCALAPPDATA")
            .env_remove("SKILLVOLUTION_DB")
            .env("SKILLVOLUTION_SYSTEM1_FAKE", "1")
            // Short, so a daemon started by a client leaves soon after the test.
            .env("SKILLVOLUTION_SYSTEM1_GRACE_MS", "1000")
    }

    /// The `skillvolution` binary in this home.
    pub fn skillvolution(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skillvolution"));
        self.isolate(&mut command);
        command
    }

    /// Installs the daemon binary through the CLI, as a user would with `--from`.
    pub fn install(&self) {
        let output = self
            .skillvolution()
            .args(["system1", "install", "--from"])
            .arg(daemon_binary())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    pub fn config(&self) -> String {
        std::fs::read_to_string(self.path().join(".skillvolution/config.toml")).unwrap_or_default()
    }
}

impl Drop for Home {
    /// Kills the daemons this home started: a client spawns them detached, so no handle exists.
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        kill_processes_with_home(self.path());
    }
}

#[cfg(target_os = "linux")]
fn kill_processes_with_home(home: &Path) {
    for pid in processes_with_home(home) {
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
    }
}

/// The processes started with `home` as their HOME.
#[cfg(target_os = "linux")]
fn processes_with_home(home: &Path) -> Vec<u32> {
    let wanted = format!("HOME={}", home.display());
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse() else {
            continue;
        };
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        if environ
            .split(|byte| *byte == 0)
            .any(|var| var == wanted.as_bytes())
        {
            pids.push(pid);
        }
    }
    pids
}

/// The live (not zombie) daemons of `home`, with the path of the binary each one runs; a
/// binary replaced since it started ends in " (deleted)".
#[cfg(target_os = "linux")]
pub fn daemons(home: &Home) -> Vec<(u32, String)> {
    processes_with_home(home.path())
        .into_iter()
        .filter_map(|pid| {
            let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
            let exe = exe.to_string_lossy().into_owned();
            exe.contains("skillvolution-system1").then_some((pid, exe))
        })
        .collect()
}

/// The client reads HOME from this process's environment, so client tests take turns.
pub fn lock_env() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Points this process at `home`, as `Home::isolate` does for a child.
pub fn enter(home: &Home) {
    // SAFETY: callers hold `lock_env`, and the test harness's other threads do not touch the
    // environment while a test runs.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("USERNAME", &home.user);
        for var in [
            "USERPROFILE",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "SKILLVOLUTION_DB",
        ] {
            std::env::remove_var(var);
        }
        std::env::set_var("SKILLVOLUTION_SYSTEM1_FAKE", "1");
        std::env::set_var("SKILLVOLUTION_SYSTEM1_GRACE_MS", "1000");
    }
}
