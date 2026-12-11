//! The waits under `[system1]` in config.toml: defaults, valid values, and what a bad value
//! does (turns System 1 off, nothing else).

mod system1_common;

use skillvolution::system1::{Waits, waits_at};
use std::{io::Write, process::Stdio, time::Duration};
use system1_common::Home;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn write_config(home: &Home, text: &str) -> std::path::PathBuf {
    let path = home.path().join(".skillvolution/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn absent_keys_use_the_defaults() {
    let home = Home::new();
    let defaults = Waits {
        hello: ms(200),
        hook_score: ms(3250),
        compare: ms(30000),
        search: ms(2000),
    };
    assert_eq!(
        waits_at(&home.path().join("missing.toml")).unwrap(),
        defaults
    );
    let path = write_config(&home, "[system1]\nenabled = true\n");
    assert_eq!(waits_at(&path).unwrap(), defaults);
}

#[test]
fn valid_keys_are_read() {
    let home = Home::new();
    let path = write_config(
        &home,
        "[system1]\nhello_wait_ms = 1\nhook_score_wait_ms = 60000\nsearch_wait_ms = 5000\ncompare_wait_ms = 60000\n",
    );
    let waits = waits_at(&path).unwrap();
    assert_eq!(waits.hello, ms(1));
    assert_eq!(waits.hook_score, ms(60000));
    assert_eq!(waits.search, ms(5000));
    assert_eq!(waits.compare, ms(60000));
}

#[test]
fn an_invalid_wait_is_an_error_naming_the_key_and_the_file() {
    let home = Home::new();
    for bad in ["0", "60001", "-5", "\"fast\"", "1.5"] {
        let path = write_config(&home, &format!("[system1]\nhook_score_wait_ms = {bad}\n"));
        let message = format!("{:#}", waits_at(&path).unwrap_err());
        assert!(
            message.contains("system1.hook_score_wait_ms"),
            "{bad}: {message}"
        );
        assert!(
            message.contains(&path.display().to_string()),
            "{bad}: {message}"
        );
    }
}

#[test]
fn an_invalid_wait_disables_system1_but_not_the_vault_commands() {
    let home = Home::new();
    home.install();
    write_config(&home, "[system1]\nenabled = true\nhook_score_wait_ms = 0\n");

    let status = home
        .skillvolution()
        .args(["system1", "status"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(status.contains("system1.hook_score_wait_ms"), "{status}");
    assert!(status.contains("config.toml"), "{status}");

    let search = home.skillvolution().args(["search", "x"]).output().unwrap();
    assert!(search.status.success(), "{search:?}");

    let mut hook = home
        .skillvolution()
        .args(["hook", "prompt"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"s","prompt":"fix the flaky test"}"#)
        .unwrap();
    assert!(hook.wait_with_output().unwrap().status.success());

    let doctor = home.skillvolution().arg("doctor").output().unwrap();
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(doctor.contains("system1.hook_score_wait_ms"), "{doctor}");
}
