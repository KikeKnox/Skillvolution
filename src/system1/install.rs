//! `system1 install` and `system1 remove`: put the daemon binary and its model under
//! `~/.skillvolution/system1/`, or take them away. The vault is never touched.

use super::{BINARY, binary_path, shutdown_daemon};
use crate::config;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use skillvolution_system1::{VERSION, paths::system1_dir};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const RELEASES: &str = "https://github.com/KikeKnox/Skillvolution/releases/download";
const TARGET: &str = env!("TARGET");
const ARCHIVE_EXT: &str = if cfg!(windows) { "zip" } else { "tar.xz" };
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Installs the daemon binary, from `from` or from this version's release, has it download
/// and verify the model, and enables System 1.
pub fn install(from: Option<&Path>) -> Result<()> {
    // A daemon running the old binary would keep serving it, and Windows cannot replace it.
    shutdown_daemon(SHUTDOWN_TIMEOUT)?;
    let target = binary_path()?;
    let dir = target.parent().expect("the binary path has a parent");
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;

    match from {
        Some(file) => copy_binary(file, &target)?,
        None => download_binary(&target)?,
    }

    println!("Fetching the model...");
    let status = Command::new(&target)
        .arg("fetch")
        .status()
        .with_context(|| format!("run {}", target.display()))?;
    if !status.success() {
        bail!("`skillvolution-system1 fetch` failed ({status})");
    }
    config::set_system1_enabled(&config::config_path()?, true)?;
    println!("System 1 is installed and enabled.");
    Ok(())
}

/// Stops the daemon if one runs, deletes `~/.skillvolution/system1/` and disables System 1.
pub fn remove() -> Result<()> {
    shutdown_daemon(SHUTDOWN_TIMEOUT)?;
    let dir = system1_dir()?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("remove {}", dir.display()));
        }
    }
    config::set_system1_enabled(&config::config_path()?, false)?;
    println!("System 1 is removed.");
    Ok(())
}

/// Copies to a temporary name first so a failed copy never leaves a half-written binary.
fn copy_binary(from: &Path, target: &Path) -> Result<()> {
    let tmp = target.with_extension("tmp");
    fs::copy(from, &tmp).with_context(|| format!("copy {}", from.display()))?;
    fs::rename(&tmp, target).with_context(|| format!("replace {}", target.display()))
}

fn download_binary(target: &Path) -> Result<()> {
    let name = format!("skillvolution-system1-{TARGET}");
    let base = format!("{RELEASES}/v{VERSION}/{name}.{ARCHIVE_EXT}");
    println!("Downloading {base}");
    let archive = get(&base)?;
    let checksum = String::from_utf8(get(&format!("{base}.sha256"))?)
        .context("the checksum file is not text")?;
    // `sha256sum` format: the hash, then the file name.
    let expected = checksum.split_whitespace().next().unwrap_or_default();
    let actual = format!("{:x}", Sha256::digest(&archive));
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("the download has SHA-256 {actual}, expected {expected}");
    }

    let scratch = tempfile::tempdir()?;
    let archive_path = scratch.path().join(format!("{name}.{ARCHIVE_EXT}"));
    fs::write(&archive_path, archive)?;
    // `tar` also reads .tar.xz and .zip (bsdtar ships with Windows 10 and later).
    let status = Command::new("tar")
        .arg("-xf")
        .arg(&archive_path)
        .arg("-C")
        .arg(scratch.path())
        .status()
        .context("run `tar` to unpack the download")?;
    if !status.success() {
        bail!("`tar` could not unpack the download ({status})");
    }
    let binary = find_file(scratch.path(), BINARY)?
        .with_context(|| format!("{BINARY} is not in the downloaded archive"))?;
    copy_binary(&binary, target)
}

fn get(url: &str) -> Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .into();
    let mut bytes = Vec::new();
    agent
        .get(url)
        .call()
        .with_context(|| format!("download {url}"))?
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .with_context(|| format!("download {url}"))?;
    Ok(bytes)
}

/// The first file called `name` under `dir`, searching subdirectories too.
fn find_file(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name)? {
                return Ok(Some(found));
            }
        } else if path.file_name().is_some_and(|file| file == name) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
