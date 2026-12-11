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
    protocol::{ItemRef, Kind, item_texts, shown_score},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use support::{Draft, sectioned};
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
    // Renamed, not deleted: Windows refuses to delete a running executable.
    for entry in std::fs::read_dir(home.system1_dir().join("bin")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::rename(&path, path.with_extension("moved")).unwrap();
    }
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

/// The texts of skill `a` of `vault(home)`, as a candidate that repeats it exactly.
fn texts_of(text: &str) -> Vec<String> {
    item_texts(text, &[], &sectioned(text))
}

/// Asks again while the daemon fills the vault.
fn similarities(client: &mut Client, texts: &[String]) -> Vec<(String, f32)> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match client.similar(texts, &items(), TIMEOUT).unwrap() {
            Scored::Scores(scores) => return scores,
            Scored::NotReady => {}
            Scored::Refused => panic!("the daemon refused"),
        }
        assert!(Instant::now() < deadline, "the daemon never answered");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_candidate_is_as_similar_to_each_item_as_it_resembles_it() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    let vault = vault(&home);
    let mut client = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();

    let same = texts_of("rust runtime");
    let scores = similarities(&mut client, &same);
    assert_eq!(scores.len(), 2);
    assert_eq!(scores[0].0, "a");
    assert!((scores[0].1 - 1.0).abs() < 1e-4, "{scores:?}");
    assert_eq!(scores[1].0, "b");
    assert!(scores[1].1 < 0.9, "{scores:?}");

    let other = similarities(&mut client, &texts_of("pasta"));
    assert!(other[0].1 < other[1].1, "{other:?}");
    assert!((other[1].1 - 1.0).abs() < 1e-4, "{other:?}");
}

#[test]
fn an_item_without_vectors_makes_a_similarity_not_ready_until_the_backfill() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    let vault = vault(&home);
    let mut client = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();
    let texts = texts_of("rust runtime");
    similarities(&mut client, &texts);

    // A skill published after the backfill has no vectors yet.
    let draft = Draft::new("c").description("later").content("later");
    Vault::open(&vault)
        .unwrap()
        .propose(&draft.proposal())
        .unwrap();
    let with_c = [
        items().to_vec(),
        vec![ItemRef {
            id: "c".into(),
            version: 1,
        }],
    ]
    .concat();
    assert_eq!(
        client.similar(&texts, &with_c, TIMEOUT).unwrap(),
        Scored::NotReady
    );
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Scored::Scores(scores) = client.similar(&texts, &with_c, TIMEOUT).unwrap() {
            assert_eq!(scores.len(), 3);
            break;
        }
        assert!(Instant::now() < deadline, "the vault was never filled");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_similarity_is_refused_while_the_model_loads_and_for_a_vault_of_another_schema() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    let vault = vault(&home);
    // SAFETY: as in `enter`; the daemon this test starts inherits it.
    unsafe { std::env::set_var("SKILLVOLUTION_SYSTEM1_FAKE_READY_MS", "1500") };
    let mut client = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();
    // SAFETY: as above.
    unsafe { std::env::remove_var("SKILLVOLUTION_SYSTEM1_FAKE_READY_MS") };
    assert!(!client.ready());
    let texts = texts_of("rust runtime");
    assert_eq!(
        client.similar(&texts, &items(), TIMEOUT).unwrap(),
        Scored::Refused
    );

    assert!(client.wait_ready(Instant::now() + TIMEOUT).unwrap());
    similarities(&mut client, &texts);
    let conn = rusqlite::Connection::open(&vault).unwrap();
    let schema: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    conn.pragma_update(None, "user_version", schema + 1)
        .unwrap();
    assert_eq!(
        client.similar(&texts, &items(), TIMEOUT).unwrap(),
        Scored::Refused
    );
}

/// Every byte of the regular files under `dir`, with the file each belongs to.
fn files_under(dir: &std::path::Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, found);
        } else if path.is_file() {
            found.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
        }
    }
}

#[test]
fn the_text_of_a_candidate_is_never_stored() {
    let _turn = lock_env();
    let home = Home::new();
    home.install();
    enter(&home);
    let vault = vault(&home);
    let mut client = Client::connect_or_spawn(&vault, TIMEOUT).unwrap();

    let marker = "zqxjvkunique7731marker";
    let texts = item_texts(&format!("{marker} rust"), &[marker.into()], marker);
    let scores = similarities(&mut client, &texts);
    assert_eq!(scores.len(), 2);

    let mut files = Vec::new();
    files_under(home.path(), &mut files);
    // The vault, its -wal and the System 1 directory are all under HOME.
    assert!(files.iter().any(|(path, _)| path.ends_with("vault.db")));
    for (path, bytes) in files {
        assert!(
            !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
            "{} holds the candidate",
            path.display()
        );
    }
}
