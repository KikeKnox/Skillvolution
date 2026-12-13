//! `SKILLVOLUTION_DB` precedence and `skillvolution relocate`, run against the built
//! binary (never against `skillvolution::setup` directly: `SetupArgs` is only
//! constructible through clap, and these process-global environment variables couldn't
//! be isolated between tests from in-process calls anyway).

// Only needed by the one test that requires a real, executable fake `claude` on
// PATH; see `write_fake_claude`.
#[cfg(unix)]
use serde_json::Value;
use skillvolution::vault::{Proposal, Vault};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn bin() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_skillvolution"));
    command.env("SKILLVOLUTION_SYSTEM1", "0");
    command
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_failure(output: &Output) {
    assert!(!output.status.success(), "expected failure but succeeded");
}

/// Publishes one valid skill into `db`, directly through the library, so the tests
/// below don't need a whole propose/evaluate round trip.
fn publish(db: &Path, id: &str) {
    let mut vault = Vault::open(db).unwrap();
    vault
        .propose(&Proposal {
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

// --- SKILLVOLUTION_DB precedence -------------------------------------------------

#[test]
fn skillvolution_db_env_var_is_the_default_database_when_no_flag_is_given() {
    let workspace = tempfile::tempdir().unwrap();
    let db = workspace.path().join("from-env/vault.sqlite3");

    let output = bin()
        .arg("export")
        .env("SKILLVOLUTION_DB", &db)
        .env_remove("HOME")
        .output()
        .unwrap();
    assert_success(&output);
    assert!(db.is_file(), "{}", db.display());
}

#[test]
fn a_db_flag_still_wins_over_skillvolution_db() {
    let workspace = tempfile::tempdir().unwrap();
    let from_env = workspace.path().join("from-env.sqlite3");
    let from_flag = workspace.path().join("from-flag.sqlite3");

    let output = bin()
        .arg("--db")
        .arg(&from_flag)
        .arg("export")
        .env("SKILLVOLUTION_DB", &from_env)
        .output()
        .unwrap();
    assert_success(&output);
    assert!(from_flag.is_file());
    assert!(!from_env.exists());
}

#[test]
fn a_relative_skillvolution_db_resolves_against_the_current_directory() {
    let workspace = tempfile::tempdir().unwrap();
    let output = bin()
        .arg("export")
        .env("SKILLVOLUTION_DB", "relative/vault.sqlite3")
        .current_dir(workspace.path())
        .output()
        .unwrap();
    assert_success(&output);
    assert!(workspace.path().join("relative/vault.sqlite3").is_file());
}

// --- relocate ---------------------------------------------------------------------

/// Writes an executable fake `claude` into `dir` that appends its argv to `log` (one
/// line per invocation, `\n`-joined) and always exits 0.
///
/// A `#!/bin/sh` script; unix-only, like the one test that calls it (repointing Claude
/// Code needs a `claude` that can actually be run, and a shebang script isn't a valid
/// executable on Windows).
#[cfg(unix)]
fn write_fake_claude(dir: &Path, log: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(dir).unwrap();
    let claude = dir.join("claude");
    fs::write(
        &claude,
        format!("#!/bin/sh\necho \"$@\" >> {}\nexit 0\n", log.display()),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Unix-only, like its only caller: reads back the `mcp add-json` calls from the fake
/// `claude`'s log (see `write_fake_claude`), leaving out the `mcp get` check that
/// precedes each registration.
#[cfg(unix)]
fn claude_log_lines(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("mcp add-json "))
        .map(str::to_owned)
        .collect()
}

struct Env {
    home: tempfile::TempDir,
    /// `home`'s path, canonicalized: `relocate` canonicalizes an existing source path
    /// (see `absolutize`), so test-side paths built for comparison must start from the
    /// same canonical base, in case the OS temp directory itself is a symlink.
    home_real: PathBuf,
    xdg_config: PathBuf,
    bin_dir: PathBuf,
}

impl Env {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let home_real = fs::canonicalize(home.path()).unwrap();
        let xdg_config = home.path().join("xdg-config");
        // Empty (no `claude` on it) by default: only the tests that need a real,
        // executable fake `claude` add one themselves, since that's unix-only (see
        // `write_fake_claude`).
        let bin_dir = home.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        Self {
            home,
            home_real,
            xdg_config,
            bin_dir,
        }
    }

    /// Base command with HOME/XDG_CONFIG_HOME/PATH pinned to this sandbox and no
    /// `--bin`, so setup and relocate both fall back to the running test binary's own
    /// path, which is a real, existing executable.
    fn command(&self) -> Command {
        let mut cmd = bin();
        cmd.env("HOME", self.home.path())
            // Isolate %APPDATA% (Devin's config dir on Windows) from the host.
            .env("APPDATA", self.home.path().join("AppData"))
            .env("XDG_CONFIG_HOME", &self.xdg_config)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            // Without these, the CLI could read the real user's config or vault.
            .env_remove("XDG_DATA_HOME")
            .env_remove("LOCALAPPDATA")
            .env_remove("USERPROFILE")
            .env_remove("SKILLVOLUTION_DB")
            .env("PATH", &self.bin_dir)
            .env("SKILLVOLUTION_NO_INPUT", "1")
            // Outside any git repo, so the project-install warning never fires.
            .current_dir(self.home.path());
        cmd
    }

    #[cfg(unix)]
    fn claude_settings(&self) -> Value {
        read_json(self.home.path().join(".claude/settings.json"))
    }

    #[cfg(unix)]
    fn opencode_config(&self) -> Value {
        read_json(self.xdg_config.join("opencode/opencode.json"))
    }

    #[cfg(unix)]
    fn devin_mcp_config(&self) -> Value {
        read_json(self.home.path().join(".config/devin/mcp_config.json"))
    }
}

#[cfg(unix)]
fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// The `--db` a settings.json Claude Code hook command was built with, read back out
/// of the (shell-quoted) SessionStart command string.
#[cfg(unix)]
fn hook_db_arg(settings: &Value) -> String {
    let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    command.to_owned()
}

// Repointing Claude Code re-runs its `claude mcp add-json` registration, which needs a
// `claude` that can actually be executed; see `write_fake_claude`.
#[cfg(unix)]
#[test]
fn relocate_moves_the_vault_repoints_every_global_client_and_backs_up_the_old_file() {
    let env = Env::new();
    let log = env.home.path().join("claude.log");
    write_fake_claude(&env.bin_dir, &log);
    let db_a = env.home_real.join("vault-a.sqlite3");
    let db_b = env.home_real.join("moved/vault-b.sqlite3");

    let output = env
        .command()
        .arg("--db")
        .arg(&db_a)
        .arg("setup")
        .arg("--client")
        .arg("all")
        .output()
        .unwrap();
    assert_success(&output);
    assert_eq!(
        claude_log_lines(&log).len(),
        1,
        "{:?}",
        claude_log_lines(&log)
    );

    publish(&db_a, "a-test-skill");

    let output = env
        .command()
        .arg("--db")
        .arg(&db_a)
        .arg("relocate")
        .arg(&db_b)
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(stdout.contains("Repointed Claude Code"), "{stdout}");
    assert!(stdout.contains("Repointed OpenCode"), "{stdout}");
    assert!(stdout.contains("Repointed Devin"), "{stdout}");
    assert!(stdout.contains("skillvolution setup --project"), "{stdout}");

    // Every global client config now points at B, not A.
    let db_b_str = db_b.to_str().unwrap();
    assert!(hook_db_arg(&env.claude_settings()).contains(db_b_str));
    assert_eq!(
        env.opencode_config()["mcp"]["skillvolution"]["command"][2],
        db_b_str
    );
    assert_eq!(
        env.devin_mcp_config()["mcpServers"]["skillvolution"]["args"][1],
        db_b_str
    );

    // Claude Code's MCP registration (outside any file) was re-run.
    assert_eq!(
        claude_log_lines(&log).len(),
        2,
        "{:?}",
        claude_log_lines(&log)
    );

    // B has the data, A is gone but kept as a renamed backup.
    let moved = Vault::open(&db_b).unwrap();
    assert!(moved.export_json().unwrap().contains("a-test-skill"));
    assert!(!db_a.exists());
    let backup = env.home_real.join("vault-a.sqlite3.relocated.bak");
    assert!(backup.is_file());
    let restored = Vault::open(&backup).unwrap();
    assert!(restored.export_json().unwrap().contains("a-test-skill"));
}

#[test]
fn relocate_onto_an_existing_path_fails_without_changing_anything() {
    let workspace = tempfile::tempdir().unwrap();
    let from = workspace.path().join("vault.sqlite3");
    let to = workspace.path().join("taken.sqlite3");
    publish(&from, "existing-skill");
    fs::write(&to, "not a vault").unwrap();

    let output = bin()
        .arg("--db")
        .arg(&from)
        .arg("relocate")
        .arg(&to)
        .env("SKILLVOLUTION_NO_INPUT", "1")
        .output()
        .unwrap();
    assert_failure(&output);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(fs::read_to_string(&to).unwrap(), "not a vault");
    let vault = Vault::open(&from).unwrap();
    assert!(vault.export_json().unwrap().contains("existing-skill"));
}

#[test]
fn relocate_with_a_missing_source_fails() {
    let workspace = tempfile::tempdir().unwrap();
    let from = workspace.path().join("missing.sqlite3");
    let to = workspace.path().join("new.sqlite3");

    let output = bin()
        .arg("--db")
        .arg(&from)
        .arg("relocate")
        .arg(&to)
        .env("SKILLVOLUTION_NO_INPUT", "1")
        .output()
        .unwrap();
    assert_failure(&output);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("nothing to relocate"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!to.exists());
}

#[test]
fn relocate_with_a_malformed_client_config_fails_before_copying() {
    let env = Env::new();
    let from = env.home_real.join("vault.sqlite3");
    let to = env.home_real.join("moved/vault.sqlite3");
    publish(&from, "kept-skill");
    let gemini_dir = env.home.path().join(".gemini");
    fs::create_dir_all(&gemini_dir).unwrap();
    fs::write(gemini_dir.join("settings.json"), "not json").unwrap();

    let output = env
        .command()
        .arg("--db")
        .arg(&from)
        .arg("relocate")
        .arg(&to)
        .output()
        .unwrap();
    assert_failure(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Gemini CLI"), "{stderr}");
    assert!(!to.exists());
    assert!(!to.parent().unwrap().exists());
    assert!(from.is_file());
}

#[test]
fn relocating_the_default_vault_tells_that_the_config_now_points_at_the_new_one() {
    let env = Env::new();
    let from = env.home_real.join(".local/share/skillvolution/skills.db");
    let to = env.home_real.join("moved/vault.sqlite3");
    publish(&from, "kept-skill");

    let output = env
        .command()
        .env_remove("SKILLVOLUTION_DB")
        .env_remove("XDG_DATA_HOME")
        .arg("relocate")
        .arg(&to)
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("close running AI client sessions"),
        "{stdout}"
    );
    assert!(stdout.contains("config.toml"), "{stdout}");
    assert!(!from.exists());
}

// --- default path: ~/.skillvolution and the global config ---------------------------

/// A command whose HOME is `home` and which cannot see the real user's XDG, Windows or
/// vault variables: with HOME alone, XDG_DATA_HOME would still point at the real vault.
fn in_home(home: &Path) -> Command {
    let mut command = bin();
    command
        .env("HOME", home)
        .env_remove("XDG_DATA_HOME")
        .env_remove("LOCALAPPDATA")
        .env_remove("USERPROFILE")
        .env_remove("SKILLVOLUTION_DB");
    command
}

fn legacy_db(home: &Path) -> PathBuf {
    home.join(".local/share/skillvolution/skills.db")
}

fn new_db(home: &Path) -> PathBuf {
    home.join(".skillvolution/skills.db")
}

fn config_file(home: &Path) -> PathBuf {
    home.join(".skillvolution/config.toml")
}

#[test]
fn a_fresh_install_puts_the_vault_in_dot_skillvolution() {
    let home = tempfile::tempdir().unwrap();

    assert_success(&in_home(home.path()).arg("export").output().unwrap());
    assert!(new_db(home.path()).is_file());
    assert!(!legacy_db(home.path()).exists());
}

#[test]
fn an_existing_legacy_vault_is_kept_and_recorded_in_the_config() {
    let home = tempfile::tempdir().unwrap();
    publish(&legacy_db(home.path()), "legacy-skill");

    let output = in_home(home.path())
        .args(["search", "legacy", "--json"])
        .output()
        .unwrap();
    assert_success(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("legacy-skill"));
    let config = skillvolution::config::load(&config_file(home.path())).unwrap();
    assert_eq!(config.vault, Some(legacy_db(home.path())));
    assert!(!new_db(home.path()).exists());
}

#[test]
fn the_config_vault_wins_over_the_default() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = home.path().join("elsewhere.db");
    skillvolution::config::set_vault(&config_file(home.path()), &elsewhere).unwrap();

    assert_success(&in_home(home.path()).arg("export").output().unwrap());
    assert!(elsewhere.is_file());
    assert!(!new_db(home.path()).exists());
}

#[test]
fn skillvolution_db_still_wins_over_the_config() {
    let home = tempfile::tempdir().unwrap();
    let from_config = home.path().join("a.db");
    let from_env = home.path().join("b.db");
    skillvolution::config::set_vault(&config_file(home.path()), &from_config).unwrap();

    let output = in_home(home.path())
        .arg("export")
        .env("SKILLVOLUTION_DB", &from_env)
        .output()
        .unwrap();
    assert_success(&output);
    assert!(from_env.is_file());
    assert!(!from_config.exists());
}

#[test]
fn the_new_vault_wins_when_both_exist_and_the_config_is_untouched() {
    let home = tempfile::tempdir().unwrap();
    publish(&legacy_db(home.path()), "legacy-skill");
    publish(&new_db(home.path()), "new-skill");

    let output = in_home(home.path())
        .args(["search", "skill", "--json"])
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("new-skill"), "{stdout}");
    assert!(!stdout.contains("legacy-skill"), "{stdout}");
    assert!(!config_file(home.path()).exists());
}

#[test]
fn a_broken_config_fails_without_creating_a_vault() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".skillvolution")).unwrap();
    fs::write(config_file(home.path()), "vault = [").unwrap();

    let output = in_home(home.path()).arg("export").output().unwrap();
    assert_failure(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config.toml"), "{stderr}");
    assert!(!new_db(home.path()).exists());
    assert!(!legacy_db(home.path()).exists());
}

#[test]
fn without_home_the_userprofile_directory_is_used() {
    let home = tempfile::tempdir().unwrap();

    let output = in_home(home.path())
        .arg("export")
        .env_remove("HOME")
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_success(&output);
    assert!(new_db(home.path()).is_file());
}

// --- relocate and global setup keep the config's vault in step ----------------------

fn config_vault(home: &Path) -> Option<PathBuf> {
    skillvolution::config::load(&config_file(home))
        .unwrap()
        .vault
}

#[test]
fn relocating_the_vault_the_config_points_at_updates_the_config() {
    let env = Env::new();
    let a = env.home_real.join("a.db");
    let b = env.home_real.join("moved/b.db");
    skillvolution::config::set_vault(&config_file(&env.home_real), &a).unwrap();
    publish(&a, "kept-skill");

    assert_success(&env.command().arg("relocate").arg(&b).output().unwrap());

    assert_eq!(config_vault(&env.home_real), Some(b));
    let output = env
        .command()
        .args(["search", "kept", "--json"])
        .output()
        .unwrap();
    assert_success(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("kept-skill"));
}

#[test]
fn relocating_the_default_vault_records_the_destination_in_the_config() {
    let env = Env::new();
    let b = env.home_real.join("moved/b.db");
    publish(&new_db(&env.home_real), "kept-skill");

    assert_success(&env.command().arg("relocate").arg(&b).output().unwrap());

    assert_eq!(config_vault(&env.home_real), Some(b));
}

#[test]
fn relocating_a_vault_the_cli_does_not_use_leaves_the_config_alone() {
    let env = Env::new();
    let a = env.home_real.join("a.db");
    let c = env.home_real.join("c.db");
    let d = env.home_real.join("moved/d.db");
    skillvolution::config::set_vault(&config_file(&env.home_real), &a).unwrap();
    publish(&c, "kept-skill");

    let output = env
        .command()
        .arg("--db")
        .arg(&c)
        .arg("relocate")
        .arg(&d)
        .output()
        .unwrap();
    assert_success(&output);

    assert_eq!(config_vault(&env.home_real), Some(a));
}

#[test]
fn global_setup_with_a_non_default_db_records_it_in_the_config() {
    let env = Env::new();
    let x = env.home_real.join("elsewhere/x.db");

    let output = env
        .command()
        .arg("--db")
        .arg(&x)
        .args(["setup", "--client", "codex"])
        .output()
        .unwrap();
    assert_success(&output);

    assert_eq!(config_vault(&env.home_real), Some(x));
}

#[test]
fn global_setup_with_the_default_db_writes_no_config() {
    let env = Env::new();

    let output = env
        .command()
        .args(["setup", "--client", "codex"])
        .output()
        .unwrap();
    assert_success(&output);

    assert!(new_db(&env.home_real).is_file());
    assert!(!config_file(&env.home_real).exists());
}

#[test]
fn global_setup_leaves_the_config_alone_when_skillvolution_db_chose_the_vault() {
    let env = Env::new();
    let x = env.home_real.join("from-env.db");

    let output = env
        .command()
        .env("SKILLVOLUTION_DB", &x)
        .args(["setup", "--client", "codex"])
        .output()
        .unwrap();
    assert_success(&output);

    assert!(!config_file(&env.home_real).exists());
}
