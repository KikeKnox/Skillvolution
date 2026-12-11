//! `skillvolution system1 install|remove|enable|disable|status`, run as a user would, each
//! test in its own HOME.

#[path = "support/mod.rs"]
mod support;
mod system1_common;

use std::{
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use system1_common::Home;

#[test]
fn install_from_a_local_binary_enables_system1() {
    let home = Home::new();
    home.install();

    let binary = home.system1_dir().join(format!(
        "bin/skillvolution-system1{}",
        std::env::consts::EXE_SUFFIX
    ));
    assert!(binary.exists());
    assert!(
        home.config().contains("enabled = true"),
        "{}",
        home.config()
    );
}

#[test]
fn install_backfills_the_configured_vault() {
    let home = Home::new();
    let db = home.path().join("vault.db");
    let draft = support::Draft::new("a")
        .description("rust runtime")
        .content("rust runtime");
    skillvolution::vault::Vault::open(&db)
        .unwrap()
        .propose(&draft.proposal())
        .unwrap();

    let output = home
        .skillvolution()
        .env("SKILLVOLUTION_DB", &db)
        .args(["system1", "install", "--from"])
        .arg(system1_common::daemon_binary())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("vectors: 2 computed"));
    let stored: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT count(*) FROM vectors", [], |row| row.get(0))
        .unwrap();
    assert!(stored > 0);
}

/// What `update` from 0.7.3 leaves: a vault the old binary opened, still at schema 10, and
/// the new binary's install, told the vault with `--db`.
#[test]
fn install_migrates_an_old_vault_named_by_db_before_backfilling() {
    let home = Home::new();
    let db = home.path().join("vault.db");
    let draft = support::Draft::new("a")
        .description("rust runtime")
        .content("rust runtime");
    skillvolution::vault::Vault::open(&db)
        .unwrap()
        .propose(&draft.proposal())
        .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE vectors").unwrap();
    conn.pragma_update(None, "user_version", 10).unwrap();
    drop(conn);

    let output = home
        .skillvolution()
        .arg("--db")
        .arg(&db)
        .args(["system1", "install", "--from"])
        .arg(system1_common::daemon_binary())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Computing vectors for the vault's skills..."));
    assert!(stdout.contains("vectors: 2 computed"), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let stored: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT count(*) FROM vectors", [], |row| row.get(0))
        .unwrap();
    assert!(stored > 0);
}

#[test]
fn install_without_a_vault_skips_the_backfill_and_creates_none() {
    let home = Home::new();
    let db = home.path().join("missing.db");

    let output = home
        .skillvolution()
        .arg("--db")
        .arg(&db)
        .args(["system1", "install", "--from"])
        .arg(system1_common::daemon_binary())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Computing vectors"));
    assert!(!db.exists());
}

#[test]
fn a_failed_backfill_is_a_warning_and_install_succeeds() {
    let home = Home::new();
    let db = home.path().join("vault.db");
    drop(skillvolution::vault::Vault::open(&db).unwrap());
    // A vault from a newer release: this binary cannot open it, so it cannot backfill it.
    rusqlite::Connection::open(&db)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();

    let output = home
        .skillvolution()
        .arg("--db")
        .arg(&db)
        .args(["system1", "install", "--from"])
        .arg(system1_common::daemon_binary())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("warning: could not compute the vault's vectors now"),
        "{stderr}"
    );
    assert!(home.config().contains("enabled = true"));
}

#[test]
fn disable_keeps_the_files_and_enable_restores() {
    let home = Home::new();
    home.install();

    assert!(
        home.skillvolution()
            .args(["system1", "disable"])
            .status()
            .unwrap()
            .success()
    );
    assert!(home.config().contains("enabled = false"));
    assert!(home.system1_dir().join("bin").exists());

    assert!(
        home.skillvolution()
            .args(["system1", "enable"])
            .status()
            .unwrap()
            .success()
    );
    assert!(home.config().contains("enabled = true"));
}

#[test]
fn enable_without_an_install_fails() {
    let home = Home::new();
    let output = home
        .skillvolution()
        .args(["system1", "enable"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not installed"));
}

#[test]
fn remove_deletes_the_system1_dir_and_leaves_the_vault() {
    let home = Home::new();
    home.install();
    let vault = home.path().join("vault.db");
    std::fs::write(&vault, "vault").unwrap();

    assert!(
        home.skillvolution()
            .args(["system1", "remove"])
            .status()
            .unwrap()
            .success()
    );

    assert!(!home.system1_dir().exists());
    assert!(home.config().contains("enabled = false"));
    assert_eq!(std::fs::read_to_string(vault).unwrap(), "vault");
}

#[test]
fn install_can_keep_a_disabled_system1_disabled() {
    let home = Home::new();
    home.install();
    assert!(
        home.skillvolution()
            .args(["system1", "disable"])
            .status()
            .unwrap()
            .success()
    );

    let output = home
        .skillvolution()
        .args(["system1", "install", "--keep-enabled-state", "--from"])
        .arg(system1_common::daemon_binary())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        home.config().contains("enabled = false"),
        "{}",
        home.config()
    );
}

#[cfg(unix)]
#[test]
fn status_tells_a_daemon_of_another_version_from_none() {
    use interprocess::local_socket::{GenericFilePath, ListenerOptions, prelude::*};
    use std::io::{BufRead, BufReader, Write};
    let home = Home::new();
    std::fs::create_dir_all(home.system1_dir()).unwrap();
    let socket = home.system1_dir().join("system1.sock");
    let name = socket.as_os_str().to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_sync().unwrap();
    let _old = std::thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap());
        let mut hello = String::new();
        stream.read_line(&mut hello).unwrap();
        let welcome = r#"{"welcome":{"version":"0.0.1","ready":true}}"#;
        writeln!(stream.get_mut(), "{welcome}").unwrap();
    });

    let report = status(&home);
    assert!(report.contains("daemon: running, unusable"), "{report}");
    assert!(report.contains("v0.0.1"), "{report}");
}

fn status(home: &Home) -> String {
    let output = home
        .skillvolution()
        .args(["system1", "status"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Starts the installed daemon directly, with a grace long enough to outlive the test body,
/// and returns once `status` sees it.
fn start_daemon(home: &Home) -> Child {
    let mut serve = Command::new(home.system1_dir().join("bin/skillvolution-system1"));
    home.isolate(&mut serve)
        .env("SKILLVOLUTION_SYSTEM1_GRACE_MS", "60000")
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let daemon = serve.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !status(home).contains("daemon: running") {
        assert!(Instant::now() < deadline, "the daemon never answered");
        sleep(Duration::from_millis(50));
    }
    daemon
}

fn assert_exits(daemon: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while daemon.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = daemon.kill();
            panic!("the daemon is still running");
        }
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn status_reports_a_running_daemon() {
    let home = Home::new();
    home.install();
    let before = status(&home);
    assert!(
        before.contains("installed: yes") && before.contains("daemon: not running"),
        "{before}"
    );

    let mut daemon = start_daemon(&home);
    let running = status(&home);
    let _ = daemon.kill();
    let _ = daemon.wait();
    assert!(running.contains("model verified: yes"), "{running}");
}

#[test]
fn remove_stops_a_running_daemon() {
    let home = Home::new();
    home.install();
    let mut daemon = start_daemon(&home);

    assert!(
        home.skillvolution()
            .args(["system1", "remove"])
            .status()
            .unwrap()
            .success()
    );

    assert_exits(&mut daemon);
    assert!(!home.system1_dir().exists());
}

#[test]
fn install_over_a_running_daemon_restarts_nothing_until_next_use() {
    let home = Home::new();
    home.install();
    let mut old = start_daemon(&home);

    home.install();

    assert_exits(&mut old);
    assert!(status(&home).contains("daemon: not running"));
    let mut next = start_daemon(&home);
    let _ = next.kill();
    let _ = next.wait();
}

#[test]
fn doctor_reports_system1_without_starting_the_daemon() {
    let home = Home::new();
    let db = home.path().join("vault.db");
    let doctor = |home: &Home| -> Option<serde_json::Value> {
        let output = home
            .skillvolution()
            .arg("--db")
            .arg(&db)
            .args(["doctor", "--json"])
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "system1")
            .cloned()
    };
    // Not installed: nothing to say.
    assert!(doctor(&home).is_none());

    home.install();
    let check = doctor(&home).expect("a system1 check once installed");
    // The fake daemon fetches no model: doctor sees the files missing.
    assert_eq!(check["status"], "warn", "{check}");
    assert!(check["detail"].as_str().unwrap().contains("model file"));
    let model = skillvolution_system1::paths::model_dir(&home.system1_dir().join("models"));
    std::fs::create_dir_all(&model).unwrap();
    for name in skillvolution_system1::paths::MODEL_FILES {
        std::fs::write(model.join(name), "x").unwrap();
    }
    let check = doctor(&home).unwrap();
    let detail = check["detail"].as_str().unwrap();
    assert!(detail.starts_with("enabled"), "{check}");
    assert!(detail.contains("matches this binary"), "{check}");
    // Doctor never starts the daemon.
    #[cfg(target_os = "linux")]
    assert!(system1_common::daemons(&home).is_empty());

    // A daemon of another version keeps every search lexical: doctor says so.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let binary = home.system1_dir().join("bin/skillvolution-system1");
        std::fs::write(&binary, "#!/bin/sh\necho skillvolution-system1 0.0.1\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let check = doctor(&home).unwrap();
        assert_eq!(check["status"], "warn", "{check}");
        let detail = check["detail"].as_str().unwrap();
        assert!(
            detail.contains("0.0.1") && detail.contains("system1 install"),
            "{check}"
        );
    }
}
