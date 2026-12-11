//! The System 1 check: whether it is installed, enabled, of this binary's version and has
//! its model. Starts no daemon and downloads nothing.

use super::Check;
use crate::{config, system1};
use skillvolution_system1::{
    VERSION,
    paths::{MODEL_FILES, model_dir, system1_dir},
};
use std::path::Path;
use std::process::{Command, Stdio};

/// `None` when System 1 is not installed (nothing to report), else one check.
pub(super) fn system1_check() -> Option<Check> {
    let binary = system1::binary_path().ok()?;
    if !binary.exists() {
        return None;
    }
    let enabled = config::config_path()
        .and_then(|path| config::load(&path))
        .map(|config| config.system1_enabled)
        .unwrap_or(false);
    let models = system1_dir().ok()?.join("models");
    Some(evaluate(
        enabled,
        daemon_version(&binary).as_deref(),
        &models,
    ))
}

/// The version the installed daemon binary reports (`--version`; it starts no daemon).
fn daemon_version(binary: &Path) -> Option<String> {
    let output = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output
        .status
        .success()
        .then(|| text.split_whitespace().last().map(str::to_owned))?
}

fn evaluate(enabled: bool, daemon: Option<&str>, models: &Path) -> Check {
    let mut problems = Vec::new();
    match daemon {
        Some(version) if version == VERSION => {}
        Some(version) => problems.push(format!(
            "the installed daemon is {version} but skillvolution is {VERSION}: a mismatch \
             silently keeps every search lexical; run `skillvolution system1 install`"
        )),
        None => problems.push(
            "the installed daemon does not report its version (broken or foreign binary); \
             run `skillvolution system1 install`"
                .to_owned(),
        ),
    }
    let dir = model_dir(models);
    if let Some(name) = MODEL_FILES.iter().find(|name| !dir.join(name).is_file()) {
        problems.push(format!(
            "the model file {name} is missing from {}; run `skillvolution system1 install`",
            dir.display()
        ));
    }
    let state = if enabled {
        "enabled"
    } else {
        "installed but disabled (`skillvolution system1 enable` turns it on)"
    };
    if problems.is_empty() {
        Check::ok(
            "system1",
            format!("{state}; daemon {VERSION} matches this binary; model files present"),
        )
    } else {
        Check::warn("system1", format!("{state}; {}", problems.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::{VERSION, evaluate};
    use skillvolution_system1::paths::{MODEL_FILES, model_dir};

    fn with_model(dir: &std::path::Path) {
        let model = model_dir(dir);
        std::fs::create_dir_all(&model).unwrap();
        for name in MODEL_FILES {
            std::fs::write(model.join(name), "x").unwrap();
        }
    }

    #[test]
    fn matching_version_and_model_files_is_ok() {
        let dir = tempfile::tempdir().unwrap();
        with_model(dir.path());
        let check = evaluate(true, Some(VERSION), dir.path());
        assert_eq!(check.status.tag(), "ok", "{}", check.detail);
        assert!(check.detail.starts_with("enabled"));
    }

    #[test]
    fn a_version_mismatch_warns_and_names_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        with_model(dir.path());
        let check = evaluate(true, Some("0.0.1"), dir.path());
        assert_eq!(check.status.tag(), "warn");
        assert!(check.detail.contains("0.0.1"), "{}", check.detail);
        assert!(check.detail.contains("system1 install"), "{}", check.detail);
    }

    #[test]
    fn missing_model_files_and_a_disabled_state_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let check = evaluate(false, Some(VERSION), dir.path());
        assert_eq!(check.status.tag(), "warn");
        assert!(check.detail.contains("disabled"), "{}", check.detail);
        assert!(check.detail.contains("model file"), "{}", check.detail);
        assert_eq!(evaluate(true, None, dir.path()).status.tag(), "warn");
    }
}
