//! `skillvolution doctor`: read-only health checks of the vault and of the
//! client configurations `setup` wrote. Every test sets HOME, XDG_CONFIG_HOME,
//! CLAUDE_CONFIG_DIR and PATH explicitly and runs the built binary as a
//! subprocess, like tests/setup_global.rs does.

#[path = "support/mod.rs"]
mod support;

// Only needed by tests that require a real, executable fake `claude` on PATH; see
// `write_fake_claude`.
#[cfg(unix)]
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Env {
    home: tempfile::TempDir,
    xdg_config: PathBuf,
    // Devin's global config dir on Windows (`%APPDATA%\devin`); sandboxed here so a
    // `setup --client all`/`devin` run in one test can't leave real files in the host
    // profile for another test (or the host) to trip over.
    appdata: PathBuf,
    empty_path: tempfile::TempDir,
    // Kept alive only so `bin`/`db`, which point inside it, stay valid for the test.
    _workspace: tempfile::TempDir,
    bin: PathBuf,
    db: PathBuf,
}

impl Env {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let xdg_config = home.path().join("xdg-config");
        let appdata = home.path().join("AppData/Roaming");
        let empty_path = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        // Named exactly `skillvolution` (see tests/setup_global.rs) and left
        // executable, since doctor's own configured-binary check requires that.
        let bin = workspace.path().join("skillvolution");
        write_executable(&bin, "#!/bin/sh\nexit 0\n");
        let db = workspace.path().join("vault.sqlite3");
        Self {
            home,
            xdg_config,
            appdata,
            empty_path,
            _workspace: workspace,
            bin,
            db,
        }
    }

    /// Base command with HOME/XDG_CONFIG_HOME/CLAUDE_CONFIG_DIR/APPDATA/PATH pinned to
    /// this sandbox and no `claude` on PATH, outside any git repo so the
    /// legacy-install warning never fires by accident.
    fn cli(&self) -> Command {
        let mut cmd = support::isolated(self.home.path());
        cmd.env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", &self.xdg_config)
            .env("APPDATA", &self.appdata)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("PATH", self.empty_path.path())
            .current_dir(self.home.path());
        cmd
    }

    /// `setup` with no `--bin`: it then defaults to its own current executable,
    /// the same default `doctor` assumes when it computes what setup would
    /// write today — so this is the only way the two can agree in a test,
    /// which runs both as the same built binary.
    fn setup(&self) -> Command {
        let mut cmd = self.cli();
        cmd.arg("--db").arg(&self.db).arg("setup");
        cmd
    }

    /// `setup --bin <bin>`, for tests that need control over the configured
    /// binary path (so it can be deleted without deleting the test binary
    /// itself).
    fn setup_with_bin(&self, bin: &Path) -> Command {
        let mut cmd = self.setup();
        cmd.arg("--bin").arg(bin);
        cmd
    }

    fn doctor(&self) -> Command {
        let mut cmd = self.cli();
        cmd.arg("--db").arg(&self.db).arg("doctor");
        cmd
    }

    // Only used to seed a foreign edit to OpenCode's config in a test that needs a
    // real, executable fake `claude` on PATH; see `write_fake_claude`.
    #[cfg(unix)]
    fn opencode_dir(&self) -> PathBuf {
        self.xdg_config.join("opencode")
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A fake `claude` that succeeds on every call: `mcp add-json` (setup's
/// registration) and `mcp get` (doctor's registration check) alike.
///
/// A `#!/bin/sh` script; unix-only, like every test that calls it. On Windows there's
/// no way to make a text file with a shebang line run as `claude` would (it isn't a
/// valid executable), so exercising a real, successful registration round-trip isn't
/// something this fake can cover there.
#[cfg(unix)]
fn write_fake_claude(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    write_executable(&dir.join("claude"), "#!/bin/sh\nexit 0\n");
    dir.to_owned()
}

// Only used to read back OpenCode's config in a test that needs a real, executable
// fake `claude` on PATH; see `write_fake_claude`.
#[cfg(unix)]
fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Sets `application_id`/`user_version` on a brand new (otherwise empty)
/// database file, bypassing `Vault::open` so doctor sees exactly the schema
/// state a real vault at that version would have without running any
/// migration itself.
fn raw_db_with_version(path: &Path, application_id: i64, user_version: i64) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.pragma_update(None, "application_id", application_id)
        .unwrap();
    conn.pragma_update(None, "user_version", user_version)
        .unwrap();
}

/// `PRAGMA application_id` of a Skillvolution vault ("SKV1"); doctor.rs's own
/// copy is private, so this mirrors `skillvolution::vault`'s constant.
const APPLICATION_ID: i64 = 0x534B_5631;

#[test]
fn fresh_home_no_clients_no_db_is_healthy_and_creates_no_database() {
    let env = Env::new();

    let output = env.doctor().output().unwrap();
    assert_success(&output);
    assert!(!env.db.exists(), "doctor must never create the database");

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[warn] vault: database: will be created on first use"),
        "{stdout}"
    );
    for name in ["Claude Code", "OpenCode", "Devin CLI"] {
        assert!(
            stdout.contains(&format!("[ok] {name}: not installed")),
            "{stdout}"
        );
    }
}

// Needs a real, executable fake `claude` on PATH so setup's `claude mcp add-json` and
// doctor's `claude mcp get` both actually run; see `write_fake_claude`.
#[cfg(unix)]
#[test]
fn after_setup_all_clients_every_client_is_up_to_date() {
    let env = Env::new();
    let bin_dir = write_fake_claude(&env.home.path().join("bin"));

    assert_success(
        &env.setup()
            .arg("--client")
            .arg("all")
            .env("PATH", &bin_dir)
            .output()
            .unwrap(),
    );

    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    for name in ["Claude Code", "OpenCode", "Devin CLI"] {
        assert!(
            stdout.contains(&format!("[ok] {name}: configured, up to date")),
            "{stdout}"
        );
    }
    assert!(stdout.contains("[ok] vault: schema"), "{stdout}");
    assert!(stdout.contains("[ok] vault: search index"), "{stdout}");
    assert!(!stdout.contains("[fail]"), "{stdout}");
}

// Needs a real, executable fake `claude` on PATH; see `write_fake_claude`.
#[cfg(unix)]
#[test]
fn editing_a_configs_mcp_command_warns_only_for_that_client() {
    let env = Env::new();
    let bin_dir = write_fake_claude(&env.home.path().join("bin"));
    assert_success(
        &env.setup()
            .arg("--client")
            .arg("all")
            .env("PATH", &bin_dir)
            .output()
            .unwrap(),
    );

    // Append a bogus extra argument to OpenCode's MCP command: the referenced
    // binary is still the real one (so this must not also fail the configured-
    // binary check), but the file no longer matches what setup would write.
    let config_path = env.opencode_dir().join("opencode.json");
    let mut config = read_json(&config_path);
    config["mcp"]["skillvolution"]["command"]
        .as_array_mut()
        .unwrap()
        .push(Value::String("--extra".to_owned()));
    fs::write(&config_path, serde_json::to_string_pretty(&config).unwrap()).unwrap();

    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[warn] OpenCode: differs from what `skillvolution setup --client opencode` would write"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(&config_path.display().to_string()),
        "{stdout}"
    );
    assert!(
        stdout.contains("[ok] Claude Code: configured, up to date"),
        "{stdout}"
    );
    assert!(!stdout.contains("[fail]"), "{stdout}");
}

#[test]
fn an_install_missing_the_prompt_hook_differs() {
    let env = Env::new();
    assert_success(
        &env.setup()
            .arg("--client")
            .arg("claude-code")
            .output()
            .unwrap(),
    );
    let up_to_date = String::from_utf8(env.doctor().output().unwrap().stdout).unwrap();
    assert!(
        up_to_date.contains("[ok] Claude Code: configured, up to date"),
        "{up_to_date}"
    );

    // What an install from before prompt retrieval looks like: no UserPromptSubmit.
    // One component per join: doctor prints the path with native separators, so a
    // literal ".claude/settings.json" would never match its output on Windows.
    let settings_path = env.home.path().join(".claude").join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("UserPromptSubmit")
        .unwrap();
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();

    let output = env.doctor().output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[warn] Claude Code: differs from what `skillvolution setup --client claude-code` would write"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(&settings_path.display().to_string()),
        "{stdout}"
    );
}

#[test]
fn deleting_the_configured_binary_fails_with_exit_code_1() {
    let env = Env::new();
    assert_success(
        &env.setup_with_bin(&env.bin)
            .arg("--client")
            .arg("claude-code")
            .output()
            .unwrap(),
    );
    fs::remove_file(&env.bin).unwrap();

    let output = env.doctor().output().unwrap();
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(&format!(
            "[fail] Claude Code binary: configured binary {} does not exist; rerun setup",
            env.bin.display()
        )),
        "{stdout}"
    );
}

#[test]
fn database_newer_than_supported_fails() {
    let env = Env::new();
    raw_db_with_version(&env.db, APPLICATION_ID, 99);

    let output = env.doctor().output().unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[fail] vault: schema"), "{stdout}");
    assert!(stdout.contains("upgrade skillvolution"), "{stdout}");
}

#[test]
fn database_older_than_supported_warns_and_is_left_unmigrated() {
    let env = Env::new();
    raw_db_with_version(&env.db, APPLICATION_ID, 2);

    let output = env.doctor().output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[warn] vault: schema"), "{stdout}");
    assert!(stdout.contains("will be upgraded"), "{stdout}");

    let conn = rusqlite::Connection::open(&env.db).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2, "doctor must never migrate the database");
}

// Needs a real, executable fake `claude` on PATH; see `write_fake_claude`.
#[cfg(unix)]
#[test]
fn json_output_parses_with_healthy_and_checks() {
    let env = Env::new();
    let bin_dir = write_fake_claude(&env.home.path().join("bin"));
    assert_success(
        &env.setup()
            .arg("--client")
            .arg("claude-code")
            .env("PATH", &bin_dir)
            .output()
            .unwrap(),
    );

    let output = env
        .doctor()
        .arg("--json")
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_success(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["healthy"], true);
    let checks = report["checks"].as_array().unwrap();
    assert!(!checks.is_empty());
    for check in checks {
        assert!(check["name"].is_string(), "{check}");
        assert!(check["status"].is_string(), "{check}");
        assert!(check["detail"].is_string(), "{check}");
    }
    assert!(
        checks
            .iter()
            .any(|c| c["status"] == "ok" && c["name"] == "Claude Code")
    );
}

/// Publishes one valid skill into `db` directly through the library.
fn publish(db: &Path, id: &str) {
    let mut vault = skillvolution::vault::Vault::open(db).unwrap();
    vault
        .propose(&skillvolution::vault::Proposal {
            id,
            description: "a test skill",
            tags: &[],
            content: "## When to use\nx\n## Procedure\nx\n## Pitfalls\nx\n## Verification\nx",
            evidence: "evidence",
            expected_version: 0,
            scope: None,
            verdict: "keep global",
            verdict_reason: "because",
            replaces_proven: false,
        })
        .unwrap();
}

#[test]
fn a_deprecated_skill_keeps_the_search_index_healthy() {
    let env = Env::new();
    publish(&env.db, "old-skill");
    skillvolution::vault::Vault::open(&env.db)
        .unwrap()
        .set_deprecated("old-skill", true)
        .unwrap();

    let output = env.doctor().output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[ok] vault: search index: 1 skill(s) indexed, no orphans"),
        "{stdout}"
    );
}

#[test]
fn a_relative_skillvolution_db_matches_what_setup_wrote() {
    let env = Env::new();
    let output = env
        .cli()
        .env("SKILLVOLUTION_DB", "vault.sqlite3")
        .args(["setup", "--client", "opencode"])
        .output()
        .unwrap();
    assert_success(&output);

    let output = env
        .cli()
        .env("SKILLVOLUTION_DB", "vault.sqlite3")
        .arg("doctor")
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[ok] OpenCode: configured, up to date"),
        "{stdout}"
    );
}

#[test]
fn a_malformed_client_config_fails_that_client_and_checks_the_others() {
    let env = Env::new();
    assert_success(&env.setup().args(["--client", "opencode"]).output().unwrap());
    let gemini_dir = env.home.path().join(".gemini");
    fs::create_dir_all(&gemini_dir).unwrap();
    fs::write(gemini_dir.join("settings.json"), "not json").unwrap();

    let output = env.doctor().output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[fail] Gemini CLI: "), "{stdout}");
    assert!(
        stdout.contains("[ok] OpenCode: configured, up to date"),
        "{stdout}"
    );
    assert!(stdout.contains("[ok] Cursor: not installed"), "{stdout}");
}

#[test]
fn a_relocated_default_vault_warns_that_the_cli_still_uses_the_default() {
    let env = Env::new();
    let default_db = env.home.path().join(".local/share/skillvolution/skills.db");
    fs::create_dir_all(default_db.parent().unwrap()).unwrap();
    fs::write(
        default_db.with_file_name("skills.db.relocated.bak"),
        "old vault",
    )
    .unwrap();

    let output = env
        .cli()
        .env_remove("SKILLVOLUTION_DB")
        .env_remove("XDG_DATA_HOME")
        // On Windows, LOCALAPPDATA outranks this HOME/XDG fallback; remove it so the
        // default database resolves to `default_db` on every platform.
        .env_remove("LOCALAPPDATA")
        .arg("doctor")
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[warn] vault: relocated"), "{stdout}");
    assert!(stdout.contains("SKILLVOLUTION_DB"), "{stdout}");
    assert!(!default_db.exists());
}

/// Breaks the search index of a vault holding `a` and `b`: `a`'s row is deleted,
/// `b`'s `fts_rowid` is nulled (leaving its row orphaned).
fn break_search_index(db: &Path) {
    publish(db, "a");
    publish(db, "b");
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute(
        "DELETE FROM skills_fts WHERE rowid = (SELECT fts_rowid FROM skills WHERE id = 'a')",
        [],
    )
    .unwrap();
    conn.execute("UPDATE skills SET fts_rowid = NULL WHERE id = 'b'", [])
        .unwrap();
}

/// Drops the UserPromptSubmit hook from what `setup --client claude-code` wrote:
/// a configured client that differs from what setup would write today.
fn outdate_claude_settings(env: &Env) -> PathBuf {
    let settings_path = env.home.path().join(".claude").join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("UserPromptSubmit")
        .unwrap();
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
    settings_path
}

#[test]
fn fix_rebuilds_a_broken_search_index() {
    let env = Env::new();
    break_search_index(&env.db);
    let output = env.doctor().output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[fail] vault: search index: 2 skill(s) missing from the index, 1 orphaned row(s)"
        ),
        "{stdout}"
    );

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[fixed] vault: search index: rebuilt, 2 skill(s) indexed"),
        "{stdout}"
    );
    assert!(
        stdout.contains("[ok] vault: search index: 2 skill(s) indexed, no orphans"),
        "{stdout}"
    );
    assert!(!stdout.contains("[fail]"), "{stdout}");
    let page = skillvolution::vault::Vault::open(&env.db)
        .unwrap()
        .search("test", None, 10, 0)
        .unwrap();
    assert_eq!(page.total, 2);
}

#[test]
fn fix_reapplies_an_outdated_configured_client_with_a_backup() {
    let env = Env::new();
    assert_success(
        &env.setup()
            .args(["--client", "claude-code"])
            .output()
            .unwrap(),
    );
    let settings_path = outdate_claude_settings(&env);
    let outdated = fs::read(&settings_path).unwrap();

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout
            .contains("[fixed] Claude Code: re-applied `skillvolution setup --client claude-code`"),
        "{stdout}"
    );
    assert!(
        stdout.contains("[ok] Claude Code: configured, up to date"),
        "{stdout}"
    );
    let backup = settings_path.with_file_name("settings.json.skillvolution.bak");
    assert_eq!(fs::read(backup).unwrap(), outdated);
}

#[test]
fn a_registration_without_client_is_flagged_and_fix_adds_it() {
    let env = Env::new();
    assert_success(&env.setup().args(["--client", "devin"]).output().unwrap());
    // What a setup from before v0.7.0 wrote: no `--client devin`.
    let path = [
        env.home.path().join(".config/devin/mcp_config.json"),
        env.xdg_config.join("devin/mcp_config.json"),
        env.appdata.join("devin/mcp_config.json"),
    ]
    .into_iter()
    .find(|p| p.exists())
    .expect("devin mcp_config.json");
    let text = fs::read_to_string(&path).unwrap();
    let old = text.replace(",\n        \"--client\",\n        \"devin\"", "");
    assert_ne!(old, text, "{text}");
    fs::write(&path, &old).unwrap();

    let output = env.doctor().output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("its MCP server is registered without `--client devin`"),
        "{stdout}"
    );

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[fixed] Devin CLI: "), "{stdout}");
    assert!(fs::read_to_string(&path).unwrap().contains("\"--client\""));
}

/// A fake `claude` whose `mcp get` reports a user-scope registration with `args`, and
/// that logs every call to `log`.
#[cfg(unix)]
fn write_fake_claude_registered(dir: &Path, log: &Path, args: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    write_executable(
        &dir.join("claude"),
        &format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1 $2\" = \"mcp get\" ]; then\n  echo 'skillvolution:'\n  echo '  Scope: User config'\n  echo '  Type: stdio'\n  echo '  Args: {args}'\nfi\nexit 0\n",
            log.display()
        ),
    );
    dir.to_owned()
}

#[cfg(unix)]
#[test]
fn a_claude_code_registration_without_client_is_flagged_and_fix_reregisters() {
    let env = Env::new();
    let log = env.home.path().join("claude.log");
    let old_args = format!("--db {} serve", env.db.display());
    let bin_dir = write_fake_claude_registered(&env.home.path().join("bin"), &log, &old_args);
    assert_success(
        &env.setup()
            .args(["--client", "claude-code"])
            .env("PATH", &bin_dir)
            .output()
            .unwrap(),
    );
    fs::write(&log, "").unwrap();

    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[warn] Claude Code MCP registration: registered without `--client claude-code`"
        ),
        "{stdout}"
    );

    let output = env
        .doctor()
        .arg("--fix")
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[fixed] Claude Code MCP registration"),
        "{stdout}"
    );
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("\"--client\",\"claude-code\""), "{calls}");

    // A registration that already has it is not flagged.
    let current = format!("{old_args} --client claude-code");
    let bin_dir = write_fake_claude_registered(&env.home.path().join("bin2"), &log, &current);
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("MCP registration"), "{stdout}");
}

// A client the user never configured (or removed) is not nagged about its registration.
#[cfg(unix)]
#[test]
fn an_unconfigured_claude_code_gets_no_registration_warning() {
    let env = Env::new();
    let bin_dir = env.home.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    // `mcp get` fails, like a CLI with no skillvolution registration.
    write_executable(&bin_dir.join("claude"), "#!/bin/sh\nexit 1\n");

    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[ok] Claude Code: installed but not configured"),
        "{stdout}"
    );
    assert!(!stdout.contains("MCP registration"), "{stdout}");
}

#[test]
fn fix_repoints_a_missing_configured_binary_at_the_current_one() {
    let env = Env::new();
    assert_success(
        &env.setup_with_bin(&env.bin)
            .args(["--client", "claude-code"])
            .output()
            .unwrap(),
    );
    fs::remove_file(&env.bin).unwrap();

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[fixed] Claude Code: "), "{stdout}");
    assert!(
        stdout.contains("[ok] Claude Code: configured, up to date"),
        "{stdout}"
    );
    assert!(!stdout.contains("[fail]"), "{stdout}");
}

#[test]
fn fix_leaves_an_installed_but_unconfigured_client_untouched() {
    let env = Env::new();
    assert_success(
        &env.setup()
            .args(["--client", "claude-code"])
            .output()
            .unwrap(),
    );
    outdate_claude_settings(&env);
    let gemini_dir = env.home.path().join(".gemini");
    fs::create_dir_all(&gemini_dir).unwrap();
    fs::write(gemini_dir.join("settings.json"), r#"{"theme": "dark"}"#).unwrap();

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[fixed] Claude Code: "), "{stdout}");
    assert!(!stdout.contains("Gemini CLI: re-applied"), "{stdout}");
    assert!(
        stdout.contains("[ok] Gemini CLI: installed but not configured"),
        "{stdout}"
    );
    let entries: Vec<_> = fs::read_dir(&gemini_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["settings.json"]);
    assert_eq!(
        fs::read_to_string(gemini_dir.join("settings.json")).unwrap(),
        r#"{"theme": "dark"}"#
    );
}

#[test]
fn a_config_that_merely_mentions_skillvolution_is_not_configured_and_fix_leaves_it_alone() {
    let env = Env::new();
    let claude_dir = env.home.path().join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.json");
    // Only a permission grant (and a model name) mention skillvolution: nothing setup
    // owns, so this Claude Code was never configured by setup.
    let original = r#"{"permissions": {"allow": ["mcp__skillvolution__search_skills"]}, "model": "skillvolution-test"}"#;
    fs::write(&settings_path, original).unwrap();

    let output = env.doctor().output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[ok] Claude Code: installed but not configured"),
        "{stdout}"
    );

    let output = env.doctor().arg("--fix").output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("[fixed] Claude Code"), "{stdout}");
    assert!(
        stdout.contains("[ok] Claude Code: installed but not configured"),
        "{stdout}"
    );
    assert_eq!(fs::read_to_string(&settings_path).unwrap(), original);
    let entries: Vec<_> = fs::read_dir(&claude_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["settings.json"], "no skill, no backup");
}

#[test]
fn without_fix_nothing_is_written() {
    let env = Env::new();
    assert_success(
        &env.setup()
            .args(["--client", "claude-code"])
            .output()
            .unwrap(),
    );
    let settings_path = outdate_claude_settings(&env);
    break_search_index(&env.db);
    let claude_dir = settings_path.parent().unwrap().to_owned();
    let snapshot = || {
        let file = |path: &Path| {
            (
                fs::read(path).unwrap(),
                fs::metadata(path).unwrap().modified().unwrap(),
            )
        };
        let mut names: Vec<_> = fs::read_dir(&claude_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        (file(&env.db), file(&settings_path), names)
    };
    let before = snapshot();

    let output = env.doctor().output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("[fixed]"), "{stdout}");
    assert!(before == snapshot(), "doctor without --fix must not write");
}

// --- client versions ------------------------------------------------------
//
// Fake CLIs on a private PATH print the version a test wants, so nothing here depends on
// which clients are installed on the machine running it.

/// A directory with one fake CLI per `(name, version output)`; with an empty output the
/// CLI prints nothing, which is not a recognisable version.
#[cfg(unix)]
fn fake_clis(dir: &Path, clis: &[(&str, &str)]) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    for (name, version) in clis {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version}'; fi\nexit 0\n"
        );
        write_executable(&dir.join(name), &script);
    }
    dir.to_owned()
}

#[cfg(unix)]
fn stored_version(db: &Path, client: &str) -> Option<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row(
        "SELECT version FROM client_versions WHERE client = ?1",
        [client],
        |row| row.get(0),
    )
    .ok()
}

#[cfg(unix)]
#[test]
fn setup_records_the_version_each_detected_client_reports() {
    let env = Env::new();
    let bin_dir = fake_clis(
        &env.home.path().join("bin"),
        &[
            ("claude", "2.1.332 (Claude Code)"),
            ("opencode", "opencode v2.2.5"),
            ("devin", ""),
        ],
    );
    let output = env
        .setup()
        .args(["--client", "claude-code,opencode,devin"])
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_success(&output);
    assert_eq!(
        stored_version(&env.db, "claude-code").as_deref(),
        Some("2.1.332")
    );
    assert_eq!(
        stored_version(&env.db, "opencode").as_deref(),
        Some("2.2.5")
    );
    // No recognisable output: nothing stored, the latest known version is assumed.
    assert_eq!(stored_version(&env.db, "devin"), None);
}

#[cfg(unix)]
#[test]
fn doctor_warns_when_a_version_changed_since_setup_and_fix_records_it() {
    let env = Env::new();
    let bin_dir = fake_clis(
        &env.home.path().join("bin"),
        &[("claude", ""), ("opencode", "opencode v1.19.5")],
    );
    assert_success(
        &env.setup()
            .args(["--client", "opencode"])
            .env("PATH", &bin_dir)
            .output()
            .unwrap(),
    );
    let healthy = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(healthy.stdout).unwrap();
    assert!(
        stdout.contains("[ok] OpenCode version: 1.19.5\n"),
        "{stdout}"
    );

    // Within the same range (same capabilities): no warning, but `--fix` records it.
    fake_clis(&bin_dir, &[("opencode", "opencode v1.19.6")]);
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[ok] OpenCode version: 1.19.6 (setup recorded 1.19.5, same capabilities"),
        "{stdout}"
    );
    let fixed = env
        .doctor()
        .arg("--fix")
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8(fixed.stdout).unwrap();
    assert!(
        stdout.contains("[fixed] OpenCode version: recorded OpenCode 1.19.6"),
        "{stdout}"
    );

    // Into another range: a warning.
    fake_clis(&bin_dir, &[("opencode", "opencode v2.2.5")]);
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[warn] OpenCode version: 2.2.5: changed since setup (was 1.19.6)"),
        "{stdout}"
    );
    assert_eq!(
        stored_version(&env.db, "opencode").as_deref(),
        Some("1.19.6")
    );

    let fixed = env
        .doctor()
        .arg("--fix")
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8(fixed.stdout).unwrap();
    assert!(
        stdout.contains("[fixed] OpenCode version: recorded OpenCode 2.2.5"),
        "{stdout}"
    );
    assert_eq!(
        stored_version(&env.db, "opencode").as_deref(),
        Some("2.2.5")
    );
    let again = env.doctor().env("PATH", &bin_dir).output().unwrap();
    let stdout = String::from_utf8(again.stdout).unwrap();
    assert!(stdout.contains("[ok] OpenCode version: 2.2.5"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_flags_a_version_newer_than_the_last_tested_as_unverified() {
    let env = Env::new();
    let bin_dir = fake_clis(
        &env.home.path().join("bin"),
        &[("opencode", "opencode v9.0.0")],
    );
    let setup = env
        .setup()
        .args(["--client", "opencode"])
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_success(&setup);
    assert!(
        String::from_utf8_lossy(&setup.stderr).contains("unverified"),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("[warn] OpenCode version: 9.0.0: newer than the last version tested"),
        "{stdout}"
    );
    assert!(!stdout.contains("changed since setup"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_warns_for_a_cli_without_a_version_and_says_not_detected_without_one() {
    let env = Env::new();
    let bin_dir = fake_clis(&env.home.path().join("bin"), &[("opencode", "")]);
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[warn] OpenCode version: unreadable: `opencode --version` failed, timed out or printed no version"
        ),
        "{stdout}"
    );
    // No CLI on PATH at all: not a problem.
    let empty = fake_clis(&env.home.path().join("empty"), &[]);
    let output = env.doctor().env("PATH", &empty).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains("[warn] OpenCode version") && !stdout.contains("unreadable"),
        "{stdout}"
    );
}

// A CLI that never answers must not hang setup or doctor: detection kills it after its
// time limit and carries on.
#[cfg(unix)]
#[test]
fn a_hanging_cli_does_not_hang_detection() {
    let env = Env::new();
    let bin_dir = env.home.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_executable(&bin_dir.join("opencode"), "#!/bin/sh\nexec /bin/sleep 60\n");
    let started = std::time::Instant::now();
    let output = env.doctor().env("PATH", &bin_dir).output().unwrap();
    assert_success(&output);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(
            "[warn] OpenCode version: unreadable: `opencode --version` failed, timed out"
        ),
        "{stdout}"
    );
}
