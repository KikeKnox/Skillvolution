//! The global `~/.skillvolution/config.toml`: where the shared vault lives and whether System 1 is on.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use toml_edit::DocumentMut;

/// Settings read from `config.toml`. Unset values are `None`.
#[derive(Debug, Default, PartialEq)]
pub struct Config {
    pub vault: Option<PathBuf>,
    /// `enabled` under `[system1]`; off when unset.
    pub system1_enabled: bool,
}

/// `$HOME/.skillvolution`, falling back to `$USERPROFILE` when HOME is unset or empty.
pub fn skillvolution_dir() -> Result<PathBuf> {
    let home = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("cannot locate the home directory; set HOME"))?;
    Ok(PathBuf::from(home).join(".skillvolution"))
}

/// Location of the global config file.
pub fn config_path() -> Result<PathBuf> {
    Ok(skillvolution_dir()?.join("config.toml"))
}

/// Reads the config at `path`. A missing file is an empty config; an empty `vault`
/// counts as unset and a relative one is resolved against the config's directory.
pub fn load(path: &Path) -> Result<Config> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    let doc: DocumentMut = text
        .parse()
        .with_context(|| format!("parse {}", path.display()))?;

    Ok(Config {
        vault: vault(&doc, path)?,
        system1_enabled: system1_enabled(&doc, path)?,
    })
}

fn vault(doc: &DocumentMut, path: &Path) -> Result<Option<PathBuf>> {
    let Some(item) = doc.get("vault") else {
        return Ok(None);
    };
    let Some(vault) = item.as_str() else {
        bail!("`vault` in {} must be a string", path.display());
    };
    if vault.is_empty() {
        return Ok(None);
    }
    let base = path.parent().unwrap_or(Path::new(""));
    Ok(Some(base.join(vault)))
}

/// `enabled` under `[system1]` in `doc`, the config at `path`; off when unset.
pub(crate) fn system1_enabled(doc: &DocumentMut, path: &Path) -> Result<bool> {
    let Some(item) = doc.get("system1").and_then(|table| table.get("enabled")) else {
        return Ok(false);
    };
    item.as_bool().ok_or_else(|| {
        anyhow!(
            "`system1.enabled` in {} must be true or false",
            path.display()
        )
    })
}

/// Sets `vault` in the config at `path`; see `edit` for how the file is written.
pub fn set_vault(path: &Path, vault: &Path) -> Result<()> {
    let vault = vault
        .to_str()
        .ok_or_else(|| anyhow!("vault path {} is not valid UTF-8", vault.display()))?;
    edit(path, |doc| {
        doc["vault"] = toml_edit::value(vault);
        Ok(())
    })
}

/// Sets `enabled` under `[system1]`, with the same guarantees as `set_vault`.
pub fn set_system1_enabled(path: &Path, enabled: bool) -> Result<()> {
    edit(path, |doc| {
        let section = doc.entry("system1").or_insert_with(toml_edit::table);
        let Some(section) = section.as_table_like_mut() else {
            bail!("`system1` in {} must be a table", path.display());
        };
        section.insert("enabled", toml_edit::value(enabled));
        Ok(())
    })
}

/// Applies `change` to the config at `path`, creating the file and its directory if needed.
/// Comments and the rest of the file are left as they were.
fn edit(path: &Path, change: impl FnOnce(&mut DocumentMut) -> Result<()>) -> Result<()> {
    let mut doc = match fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .with_context(|| format!("parse {}", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => DocumentMut::new(),
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    change(&mut doc)?;

    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    // Write-then-rename so a crash never leaves a half-written config.
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, doc.to_string()).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))
}
