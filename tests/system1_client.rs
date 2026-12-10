//! The client against the real daemon binary (fake scorer) and against a daemon that never
//! answers. Each test has its own HOME; they take turns because the client reads the
//! process environment.

#[path = "support/mod.rs"]
mod support;
mod system1_common;

use interprocess::local_socket::{GenericFilePath, ListenerOptions, prelude::*};
use skillvolution::{
    system1::{Client, Scored},
    vault::Vault,
};
use skillvolution_system1::{
    paths::socket_name,
    protocol::{ItemRef, Kind, shown_score},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use support::Draft;
use system1_common::{Home, enter, lock_env};

const TIMEOUT: Duration = Duration::from_secs(10);

/// A vault in `home` with skill `a` ("rust runtime") and skill `b` ("pasta").
fn vault(home: &Home) -> PathBuf {
    let path = home.path().join("vault.db");
    let mut vault = Vault::open(&path).unwrap();
    for (id, text) in [("a", "rust runtime"), ("b", "pasta")] {
        let draft = Draft::new(id).description(text).content(text);
        vault.propose(&draft.proposal()).unwrap();
    }
    path
}

fn items() -> [ItemRef; 2] {
    ["a", "b"].map(|id| ItemRef {
        id: id.into(),
        version: 1,
    })
}

/// Scores as the search tools show them, asking again while the daemon fills the vault.
fn scores(client: &mut Client, query: &str) -> Vec<(String, f64)> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Scored::Scores(scores) = client.score(query, &items(), Kind::Skill, TIMEOUT).unwrap()
        {
            return scores
                .into_iter()
                .map(|(id, score)| (id, shown_score(score)))
                .collect();
        }
        assert!(Instant::now() < deadline, "the daemon never scored");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A vault path for the tests that never score.
fn no_vault(home: &Home) -> PathBuf {
    home.path().join("none.db")
}

#[test]
fn the_client_spawns_the_daemon_once_and_scores() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);

    let vault = vault(&home);

    let mut first = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();
    assert!(first.ready());
    let scores = scores(&mut first, "rust runtime");
    assert_eq!(scores, vec![("a".to_string(), 1.0), ("b".to_string(), 0.0)]);
    // The vectors are in the vault now, so the next score answers at once.
    let pasta = first
        .score("pasta", &items(), Kind::Skill, TIMEOUT)
        .unwrap();
    let Scored::Scores(pasta) = pasta else {
        panic!("{pasta:?}")
    };
    assert_eq!(shown_score(pasta[1].1), 1.0);

    // With the binary gone nothing can be spawned, so this only works by reusing the daemon.
    std::fs::remove_dir_all(home.system1_dir().join("bin")).unwrap();
    let mut second = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();
    let pasta = second
        .score("pasta", &items(), Kind::Skill, TIMEOUT)
        .unwrap();
    let Scored::Scores(pasta) = pasta else {
        panic!("{pasta:?}")
    };
    assert_eq!(shown_score(pasta[1].1), 1.0);
}

#[test]
fn the_client_times_out_instead_of_hanging_when_the_daemon_is_stuck() {
    let _turn = lock_env();
    let home = Home::new();
    enter(&home);
    std::fs::create_dir_all(home.system1_dir()).unwrap();
    let socket = socket_name().unwrap();
    let name = socket.as_os_str().to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_sync().unwrap();
    // Accepts and then says nothing.
    let _stuck = std::thread::spawn(move || {
        let held: Vec<_> = listener.incoming().take(1).collect();
        std::thread::sleep(Duration::from_secs(5));
        drop(held);
    });

    let started = Instant::now();
    let result = Client::connect_or_spawn(&no_vault(&home), Duration::from_millis(300));
    assert!(result.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn installing_over_a_running_daemon_never_leaves_the_old_binary_serving() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    drop(Client::connect_or_spawn(&no_vault(&home), TIMEOUT).unwrap());

    // Searches keep connecting during the install, and start the daemon whenever none runs.
    let done = Arc::new(AtomicBool::new(false));
    let searching = Arc::clone(&done);
    let vault = no_vault(&home);
    let searches = std::thread::spawn(move || {
        while !searching.load(Ordering::SeqCst) {
            let _ = Client::connect_or_spawn(&vault, Duration::from_millis(500));
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    home.install();
    done.store(true, Ordering::SeqCst);
    searches.join().unwrap();

    for (pid, exe) in system1_common::daemons(&home) {
        assert!(
            !exe.ends_with(" (deleted)"),
            "daemon {pid} runs the old {exe}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_daemon_the_client_started_is_reaped_when_it_exits() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    drop(Client::connect_or_spawn(&no_vault(&home), TIMEOUT).unwrap());
    let daemons = system1_common::daemons(&home);
    assert_eq!(daemons.len(), 1, "{daemons:?}");
    let pid = daemons[0].0;

    assert!(skillvolution::system1::shutdown_daemon(TIMEOUT).unwrap());
    // A zombie keeps its /proc entry until its parent, this process, waits for it.
    let deadline = Instant::now() + TIMEOUT;
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < deadline, "daemon {pid} was never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }
}
