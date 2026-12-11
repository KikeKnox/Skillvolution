//! Where System 1 keeps its files and listens.

use anyhow::{Result, anyhow};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

/// `~/.skillvolution/system1`, with home found as the main binary's `skillvolution_dir`
/// does: `HOME`, then `USERPROFILE`.
pub fn system1_dir() -> Result<PathBuf> {
    let home = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("cannot locate the home directory; set HOME"))?;
    Ok(PathBuf::from(home).join(".skillvolution").join("system1"))
}

/// The pinned model's repository and commit (`fetch::MODEL` is built from these), and the
/// files it needs: kept here, without the engine's dependencies, so that `skillvolution doctor`
/// can see whether the model is on disk.
pub const MODEL_REPO: &str = "ibm-granite/granite-embedding-97m-multilingual-r2";
pub const MODEL_REVISION: &str = "d0638e6c9b1f30388df3fd3187951b547c422883";
pub const MODEL_FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

/// The directory of the pinned model under `models`, as `fetch::ModelPin::dir` names it.
pub fn model_dir(models: &std::path::Path) -> PathBuf {
    models.join(format!("{MODEL_REPO}@{MODEL_REVISION}"))
}

/// The longest socket path every Unix takes: macOS holds 104 bytes, Linux 108.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

/// The daemon's local socket as a path for `interprocess`'s `GenericFilePath`: a socket file
/// in `system1_dir()` on Unix, or in this user's runtime directory when that path is too long
/// for a socket.
#[cfg(unix)]
pub fn socket_name() -> Result<PathBuf> {
    Ok(socket_in(&system1_dir()?, private_runtime_dir()))
}

/// `system1.sock` in `dir`, or, when that path is too long, a name unique to `dir` in
/// `runtime_dir`. Without a runtime directory the long path stays: binding it fails, and the
/// search stays lexical.
#[cfg(unix)]
fn socket_in(dir: &Path, runtime_dir: Option<PathBuf>) -> PathBuf {
    let socket = dir.join("system1.sock");
    match runtime_dir {
        Some(runtime_dir) if socket.as_os_str().len() > MAX_SOCKET_PATH => {
            let hash = fnv1a(dir.as_os_str().as_encoded_bytes());
            runtime_dir.join(format!("skillvolution-system1-{hash:016x}.sock"))
        }
        _ => socket,
    }
}

/// A directory only this user can enter, for the socket: `XDG_RUNTIME_DIR` on Linux,
/// `TMPDIR` on macOS (per user there, unlike Linux's shared `/tmp`).
#[cfg(unix)]
fn private_runtime_dir() -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let var = if cfg!(target_os = "macos") {
        "TMPDIR"
    } else {
        "XDG_RUNTIME_DIR"
    };
    let dir = PathBuf::from(std::env::var_os(var).filter(|value| !value.is_empty())?);
    let meta = std::fs::metadata(&dir).ok()?;
    let home = std::fs::metadata(system1_dir().ok()?.parent()?.parent()?).ok()?;
    let private =
        meta.is_dir() && meta.uid() == home.uid() && meta.permissions().mode() & 0o077 == 0;
    private.then_some(dir)
}

/// FNV-1a: a stable hash, the same in the daemon and the client.
#[cfg(unix)]
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The daemon's local socket as a path for `interprocess`'s `GenericFilePath`: a named pipe
/// per user on Windows, where pipes live in one machine-wide namespace.
#[cfg(windows)]
pub fn socket_name() -> Result<PathBuf> {
    let user = std::env::var("USERNAME")
        .ok()
        .filter(|user| !user.is_empty())
        .ok_or_else(|| anyhow!("cannot name the System 1 pipe; set USERNAME"))?;
    Ok(PathBuf::from(format!(
        r"\\.\pipe\skillvolution-system1-{user}"
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_short_home_keeps_the_socket_in_the_system1_dir() {
        let dir = Path::new("/home/ana/.skillvolution/system1");
        let runtime = Some(PathBuf::from("/run/user/1000"));
        assert_eq!(socket_in(dir, runtime), dir.join("system1.sock"));
    }

    #[test]
    fn a_long_home_moves_the_socket_to_the_runtime_dir() {
        let long = format!("/home/{}/.skillvolution/system1", "a".repeat(100));
        let other = format!("/home/{}/.skillvolution/system1", "b".repeat(100));
        let runtime = || Some(PathBuf::from("/run/user/1000"));

        let socket = socket_in(Path::new(&long), runtime());
        assert!(socket.starts_with("/run/user/1000"), "{}", socket.display());
        assert!(socket.as_os_str().len() <= MAX_SOCKET_PATH);
        assert_eq!(socket, socket_in(Path::new(&long), runtime()));
        assert_ne!(socket, socket_in(Path::new(&other), runtime()));
        // Without a private runtime directory the path stays, and binding it fails.
        assert_eq!(
            socket_in(Path::new(&long), None),
            Path::new(&long).join("system1.sock")
        );
    }
}
