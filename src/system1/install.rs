//! `system1 install` and `system1 remove`: put the daemon binary and its model under
//! `~/.skillvolution/system1/`, or take them away. The vault is never touched.

use super::{BINARY, binary_path, shutdown_daemon};
use crate::config;
use crate::vault::Vault;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use skillvolution_system1::{VERSION, paths::system1_dir};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::Duration,
};

const RELEASES: &str = "https://github.com/KikeKnox/Skillvolution/releases/download";
const TARGET: &str = env!("TARGET");
const ARCHIVE_EXT: &str = if cfg!(windows) { "zip" } else { "tar.xz" };
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
/// How often and how long a file operation is retried that Windows refuses while the exiting
/// daemon still runs its binary.
const RETRY: Duration = Duration::from_millis(100);
const RETRIES: u32 = 30;

/// Installs the daemon binary, from `from` or from this version's release, has it download
/// and verify the model, computes the vectors of `vault`, and enables System 1 if `enable`.
pub fn install(from: Option<&Path>, enable: bool, vault: &Path) -> Result<()> {
    let target = binary_path()?;
    let dir = target.parent().expect("the binary path has a parent");
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;

    // Staged next to the target, so a failed copy or download never touches the installed
    // binary, and the daemon keeps serving searches meanwhile.
    let staged = target.with_extension("new");
    match from {
        Some(file) => {
            fs::copy(file, &staged).with_context(|| format!("copy {}", file.display()))?;
        }
        None => download_binary(&staged)?,
    }
    replace_binary(&staged, &target)?;
    // Only now: a search that starts the daemon from here on starts the new binary. Stopped
    // before the swap, a search in between would start the old one again.
    shutdown_daemon(SHUTDOWN_TIMEOUT)?;
    #[cfg(windows)]
    let _ = retry(|| fs::remove_file(target.with_extension("old")));

    println!("Fetching the model...");
    let status = Command::new(&target)
        .arg("fetch")
        .status()
        .with_context(|| format!("run {}", target.display()))?;
    if !status.success() {
        bail!("`skillvolution-system1 fetch` failed ({status})");
    }
    backfill(&target, vault);
    if !enable {
        println!("System 1 is installed.");
        return Ok(());
    }
    config::set_system1_enabled(&config::config_path()?, true)?;
    println!("System 1 is installed and enabled.");
    Ok(())
}

/// Has the daemon compute the vectors `vault` lacks, so the first search finds them. No vault
/// yet, nothing to compute. A failure is only a warning: the daemon fills them in on its
/// first use anyway.
fn backfill(binary: &Path, vault: &Path) {
    if !vault.exists() {
        return;
    }
    if let Err(err) = run_backfill(binary, vault) {
        eprintln!("warning: could not compute the vault's vectors now: {err:#}");
    }
}

fn run_backfill(binary: &Path, vault: &Path) -> Result<()> {
    // The daemon only accepts the schema it was built for, and only the main binary
    // migrates: after `update`, the vault is still at the old release's schema.
    Vault::open(vault).with_context(|| format!("open {}", vault.display()))?;
    // The daemon's output only shows once it is done.
    println!("Computing vectors for the vault's skills...");
    let output = Command::new(binary)
        .arg("backfill")
        .arg("--vault")
        .arg(vault)
        .output()
        .with_context(|| format!("run {}", binary.display()))?;
    if !output.status.success() {
        bail!(
            "`skillvolution-system1 backfill` failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    print!("{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

/// Disables System 1, stops the daemon if one runs, and deletes `~/.skillvolution/system1/`.
pub fn remove() -> Result<()> {
    // First, so that no search starts the daemon again while its files go.
    config::set_system1_enabled(&config::config_path()?, false)?;
    shutdown_daemon(SHUTDOWN_TIMEOUT)?;
    let dir = system1_dir()?;
    match retry(|| fs::remove_dir_all(&dir)) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("remove {}", dir.display()));
        }
    }
    println!("System 1 is removed.");
    Ok(())
}

/// Moves `staged` over `target`. Unix replaces a running binary at once. Windows cannot, but
/// can rename it: the running one moves aside to `.old`, deleted once its daemon is gone.
fn replace_binary(staged: &Path, target: &Path) -> Result<()> {
    #[cfg(windows)]
    if target.exists() {
        let old = target.with_extension("old");
        // Left over from an install whose daemon outlived it.
        let _ = retry(|| fs::remove_file(&old));
        retry(|| fs::rename(target, &old))
            .with_context(|| format!("move {} aside", target.display()))?;
    }
    retry(|| fs::rename(staged, target)).with_context(|| format!("replace {}", target.display()))
}

/// Runs `operation` until it succeeds or `RETRIES` attempts failed: on Windows a file stays
/// in use for a moment after the daemon closed its pipe.
fn retry(mut operation: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut attempt = 1;
    loop {
        match operation() {
            Err(err) if attempt < RETRIES && err.kind() != std::io::ErrorKind::NotFound => {
                attempt += 1;
                sleep(RETRY);
            }
            result => return result,
        }
    }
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
    fs::copy(&binary, target).with_context(|| format!("copy {}", binary.display()))?;
    Ok(())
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

/// The first file called `name` under `dir`, searching subdirectories too, but not through
/// symbolic links, so a link loop in the archive cannot make it recurse forever.
fn find_file(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if let Some(found) = find_file(&path, name)? {
                return Ok(Some(found));
            }
        } else if path.file_name().is_some_and(|file| file == name) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn find_file_does_not_follow_a_symlink_loop() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        std::os::unix::fs::symlink(dir.path(), nested.join("loop")).unwrap();
        fs::write(nested.join(BINARY), "binary").unwrap();

        assert_eq!(
            find_file(dir.path(), BINARY).unwrap(),
            Some(nested.join(BINARY))
        );
        assert_eq!(find_file(dir.path(), "missing").unwrap(), None);
    }
}
