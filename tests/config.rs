use std::fs;
use std::path::Path;

use skillvolution::config::{Config, load, set_system1_enabled, set_vault};

fn write(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
}

#[test]
fn a_missing_config_loads_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let config = load(&dir.path().join("config.toml")).unwrap();
    assert_eq!(config, Config::default());
}

#[test]
fn an_empty_vault_counts_as_unset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "vault = \"\"\n");
    assert_eq!(load(&path).unwrap().vault, None);
}

#[test]
fn a_relative_vault_resolves_against_the_config_dir() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "vault = \"v/skills.db\"\n");
    assert_eq!(
        load(&path).unwrap().vault,
        Some(dir.path().join("v/skills.db"))
    );
}

#[test]
fn invalid_toml_is_an_error_naming_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "vault = = nope\n");
    let err = load(&path).unwrap_err();
    assert!(err.to_string().contains(&path.display().to_string()));
}

#[test]
fn a_non_string_vault_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "vault = 3\n");
    let err = load(&path).unwrap_err();
    assert!(err.to_string().contains("vault"));
}

#[test]
fn set_vault_creates_the_directory_and_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub/config.toml");
    let vault = dir.path().join("skills.db");
    set_vault(&path, &vault).unwrap();
    assert!(path.exists());
    assert_eq!(load(&path).unwrap().vault, Some(vault));
}

#[test]
fn set_vault_keeps_comments_and_other_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "# mine\n[system1]\nenabled = true\n");
    let vault = dir.path().join("skills.db");
    set_vault(&path, &vault).unwrap();

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("# mine"));
    assert!(text.contains("enabled = true"));
    let vault_line = text.find("vault = ").unwrap();
    assert!(vault_line < text.find("[system1]").unwrap());
    assert_eq!(load(&path).unwrap().vault, Some(vault));
}

#[test]
fn set_vault_replaces_an_existing_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    set_vault(&path, &dir.path().join("one.db")).unwrap();
    let second = dir.path().join("two.db");
    set_vault(&path, &second).unwrap();

    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text.matches("vault =").count(), 1);
    assert_eq!(load(&path).unwrap().vault, Some(second));
}

#[test]
fn system1_is_disabled_unless_the_config_enables_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert!(!load(&path).unwrap().system1_enabled);
    write(&path, "[system1]\nenabled = true\n");
    assert!(load(&path).unwrap().system1_enabled);
    write(&path, "[system1]\nenabled = \"yes\"\n");
    assert!(load(&path).is_err());
}

#[test]
fn set_system1_enabled_keeps_the_rest_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write(&path, "# mine\nvault = \"v.db\"\n");
    set_system1_enabled(&path, true).unwrap();
    set_system1_enabled(&path, false).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("# mine\nvault = \"v.db\"\n"), "{text}");
    assert!(text.contains("[system1]\nenabled = false"), "{text}");
}
