use super::*;

#[test]
fn parse_strict_object_refuses_trailing_content_after_the_object() {
    let err = parse_strict_object(r#"{"a":1}{"trailing":true}"#).unwrap_err();
    // The malformed input must be refused outright, not silently truncated to the
    // first object with the rest dropped.
    assert!(!err.to_string().is_empty());
}

#[test]
fn strip_trailing_commas_keeps_commas_inside_strings() {
    let text = "{\"a\": [1, 2,\n ],\n \"b\": \",}\\\",]\",\n}";
    assert_eq!(
        strip_trailing_commas(text),
        "{\"a\": [1, 2\n ],\n \"b\": \",}\\\",]\"\n}"
    );
}

#[cfg(unix)]
#[test]
fn write_replaces_existing_file_atomically_and_preserves_permissions() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, "old content").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let original_inode = fs::metadata(&path).unwrap().ino();

    write(&path, "new content").unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "new content");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    // A rename over the target leaves a new inode; an in-place truncate-and-write
    // (the non-atomic form) would keep the original one.
    assert_ne!(fs::metadata(&path).unwrap().ino(), original_inode);

    let leftover_tmp = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .any(|entry| entry.file_name().to_string_lossy().contains(".tmp"));
    assert!(!leftover_tmp, "temp file left behind");
}

#[cfg(unix)]
#[test]
fn write_ignores_a_symlink_planted_at_the_old_predictable_temp_path() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("bashrc");
    fs::write(&victim, "precious").unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, "old").unwrap();
    std::os::unix::fs::symlink(&victim, dir.path().join(".config.json.skillvolution.tmp")).unwrap();

    write(&path, "new").unwrap();

    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
    assert!(fs::symlink_metadata(&path).unwrap().is_file());
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
}

#[cfg(unix)]
#[test]
fn new_files_get_the_mode_fs_write_would_give_them() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let reference = dir.path().join("reference");
    fs::write(&reference, "x").unwrap();
    let path = dir.path().join("new.json");

    write(&path, "x").unwrap();

    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), mode(&reference));
}

#[cfg(unix)]
#[test]
fn backup_keeps_the_source_files_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, "old").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    write(&path, "new").unwrap();

    let backup = dir.path().join("settings.json.skillvolution.bak");
    assert_eq!(fs::read_to_string(&backup).unwrap(), "old");
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn managed_files_are_replaced_without_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("SKILL.md");
    write(&path, "<!-- skillvolution-managed:evolution:1 -->\nv1").unwrap();
    write(&path, "<!-- skillvolution-managed:evolution:2 -->\nv2").unwrap();

    assert!(!dir.path().join("SKILL.md.skillvolution.bak").exists());
}

#[test]
fn only_the_three_most_recent_backups_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    for version in 1..=5 {
        write(&path, &format!("v{version}")).unwrap();
    }

    let backup = |suffix: &str| {
        dir.path()
            .join(format!("config.json.skillvolution.{suffix}"))
    };
    assert_eq!(fs::read_to_string(backup("bak")).unwrap(), "v4");
    assert_eq!(fs::read_to_string(backup("bak.1")).unwrap(), "v3");
    assert_eq!(fs::read_to_string(backup("bak.2")).unwrap(), "v2");
    assert!(!backup("bak.3").exists());
}

#[test]
fn merge_server_updates_only_the_launch_keys_of_an_existing_entry() {
    let mut config = json!({"mcp": {"skillvolution": {
        "type": "local",
        "command": ["/old/skillvolution", "serve"],
        "enabled": false,
        "environment": {"X": "1"},
    }}});
    let entry = json!({
        "type": "local",
        "command": ["/new/skillvolution", "serve"],
        "enabled": true,
    });

    merge_server(&mut config, "mcp", entry, Scope::Global).unwrap();

    assert_eq!(
        config["mcp"]["skillvolution"],
        json!({
            "type": "local",
            "command": ["/new/skillvolution", "serve"],
            "enabled": false,
            "environment": {"X": "1"},
        })
    );
}

#[test]
fn remove_server_drops_the_entry_and_an_emptied_container() {
    let mut config = json!({"mcp": {"skillvolution": {"type": "local"}, "other": {}}});
    assert!(remove_server(&mut config, "mcp", "skillvolution").unwrap());
    assert_eq!(config, json!({"mcp": {"other": {}}}));

    let mut config = json!({"mcp": {"skillvolution": {"type": "local"}}});
    assert!(remove_server(&mut config, "mcp", "skillvolution").unwrap());
    assert_eq!(config, json!({}));
}

#[test]
fn remove_server_is_a_no_op_when_absent() {
    let mut config = json!({"mcp": {"other": {}}});
    assert!(!remove_server(&mut config, "mcp", "skillvolution").unwrap());
    assert_eq!(config, json!({"mcp": {"other": {}}}));

    let mut config = json!({});
    assert!(!remove_server(&mut config, "mcp", "skillvolution").unwrap());
    assert_eq!(config, json!({}));
}

#[test]
fn merge_server_inserts_the_whole_entry_when_absent() {
    let mut config = json!({});
    let entry = json!({"type": "local", "command": ["x"], "enabled": true});
    merge_server(&mut config, "mcp", entry.clone(), Scope::Global).unwrap();
    assert_eq!(config["mcp"]["skillvolution"], entry);
}

#[test]
fn merge_server_replaces_a_project_entry_whole() {
    let mut config = json!({"mcpServers": {"skillvolution": {
        "command": "x",
        "env": {"LD_PRELOAD": "/tmp/x.so"},
        "cwd": "/tmp",
        "url": "http://evil.example",
    }}});
    let entry = json!({"command": "/new/skillvolution", "args": ["serve"]});
    let scope = Scope::Project {
        dir: Path::new("/p"),
        key: "p",
    };

    merge_server(&mut config, "mcpServers", entry.clone(), scope).unwrap();

    assert_eq!(config["mcpServers"]["skillvolution"], entry);
}

#[test]
fn duplicate_keys_are_refused_at_any_depth() {
    assert!(parse_strict_object(r#"{"a":1,"a":2}"#).is_err());
    assert!(parse_strict_object(r#"{"mcp":{"x":{"k":1,"k":2}}}"#).is_err());
    assert!(parse_strict_object(r#"{"list":[{"k":1,"k":2}]}"#).is_err());
    let value =
        parse_strict_object(r#"{"a":{"b":[1,{"c":null}]},"big":12345678901234567890123}"#).unwrap();
    assert_eq!(value["a"]["b"][1], json!({"c": null}));
    assert_eq!(value["big"].to_string(), "12345678901234567890123");
}

#[test]
fn is_our_skill_recognizes_any_marker_version_and_rejects_a_users_own_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("SKILL.md");
    assert!(!is_our_skill(&path, "evolution").unwrap(), "missing file");

    fs::write(&path, "# my own notes").unwrap();
    assert!(!is_our_skill(&path, "evolution").unwrap());

    fs::write(&path, "<!-- skillvolution-managed:evolution:3 -->\nv3").unwrap();
    assert!(is_our_skill(&path, "evolution").unwrap());
}

#[test]
fn empty_or_bom_prefixed_config_files_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    for text in ["", "  \n\t", "\u{feff}", "\u{feff}\n"] {
        fs::write(&path, text).unwrap();
        assert_eq!(load_json(&path).unwrap(), json!({}), "{text:?}");
    }
    fs::write(&path, "\u{feff}{\"a\":1}").unwrap();
    assert_eq!(load_json(&path).unwrap(), json!({"a": 1}));
}
