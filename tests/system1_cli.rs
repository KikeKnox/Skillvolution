//! `skillvolution system1 install|remove|enable|disable|status`, run as a user would, each
//! test in its own HOME.

mod system1_common;

use std::{
    process::Stdio,
    thread::sleep,
    time::{Duration, Instant},
};
use system1_common::{Home, daemon_binary};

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
fn status_reports_a_running_daemon() {
    let home = Home::new();
    home.install();
    let status = || {
        let output = home
            .skillvolution()
            .args(["system1", "status"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let before = status();
    assert!(
        before.contains("installed: yes") && before.contains("daemon: not running"),
        "{before}"
    );

    let mut serve = std::process::Command::new(daemon_binary());
    home.isolate(&mut serve)
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let mut daemon = serve.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let running = loop {
        let text = status();
        if text.contains("daemon: running") || Instant::now() >= deadline {
            break text;
        }
        sleep(Duration::from_millis(50));
    };
    let _ = daemon.kill();
    let _ = daemon.wait();
    assert!(
        running.contains("daemon: running") && running.contains("model verified: yes"),
        "{running}"
    );
}
