//! Where System 1 keeps its files and listens.

use anyhow::{Result, anyhow};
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

/// The daemon's local socket as a path for `interprocess`'s `GenericFilePath`: a socket file
/// in `system1_dir()` on Unix.
#[cfg(unix)]
pub fn socket_name() -> Result<PathBuf> {
    Ok(system1_dir()?.join("system1.sock"))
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
