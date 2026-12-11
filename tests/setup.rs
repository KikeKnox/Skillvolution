use skillvolution::setup;

use clap::Parser;
use serde_json::{Value, json};
use std::{fs, path::Path};

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    setup: setup::SetupArgs,
}

/// The default test binary's relative path: a directory with spaces (covering shell
/// quoting) containing a file literally named `skillvolution`, since hook ownership
/// (see `owned_command` in `src/setup/hooks.rs`) matches on that exact file name.
const DEFAULT_BIN: &str = "bin dir with spaces/skillvolution";

fn install(project: &Path, client: &str) -> anyhow::Result<()> {
    install_full(project, client, DEFAULT_BIN, None)
}

fn install_full(
    project: &Path,
    client: &str,
    bin_name: &str,
    project_key: Option<&str>,
) -> anyhow::Result<()> {
    let bin = project.join(bin_name);
    if !bin.exists() {
        if let Some(parent) = bin.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&bin, "test binary")?;
    }
    let mut argv = vec![
        "setup".to_owned(),
        "--project".to_owned(),
        project.to_string_lossy().into_owned(),
        "--client".to_owned(),
        client.to_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        project
            .join("data with spaces/vault.sqlite3")
            .to_string_lossy()
            .into_owned(),
    ];
    if let Some(key) = project_key {
        argv.push("--project-key".to_owned());
        argv.push(key.to_owned());
    }
    setup::run(Cli::parse_from(argv).setup)
}

fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn preserves_settings_and_instructions_with_backups_and_idempotence() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let original = "{\"model\":\"existing\",\"mcp\":{\"other\":{\"enabled\":false}},\"instructions\":[\"team.md\"]}";
    fs::write(p.join("opencode.json"), original).unwrap();
    fs::write(p.join("CLAUDE.md"), "# My instructions\nKeep me.\n").unwrap();
    install(p, "both").unwrap();
    let config = read_json(p.join("opencode.json"));
    assert_eq!(config["model"], "existing");
    assert_eq!(config["mcp"]["other"]["enabled"], false);
    // No legacy instructions entry was present, so nothing is added.
    assert_eq!(config["instructions"], json!(["team.md"]));
    assert_eq!(
        fs::read_to_string(p.join("opencode.json.skillvolution.bak")).unwrap(),
        original
    );
    // CLAUDE.md carries no legacy markers, so setup leaves it untouched: no rewrite, no backup.
    assert_eq!(
        fs::read_to_string(p.join("CLAUDE.md")).unwrap(),
        "# My instructions\nKeep me.\n"
    );
    assert!(!p.join("CLAUDE.md.skillvolution.bak").exists());

    let oc_before = fs::read(p.join("opencode.json")).unwrap();
    let agents_before = fs::read(p.join("AGENTS.md")).unwrap();
    install(p, "both").unwrap();
    assert_eq!(fs::read(p.join("opencode.json")).unwrap(), oc_before);
    assert_eq!(fs::read(p.join("AGENTS.md")).unwrap(), agents_before);
    assert!(!p.join("opencode.json.skillvolution.bak.1").exists());
    assert!(!p.join("AGENTS.md.skillvolution.bak.1").exists());
}

#[test]
fn existing_key_order_and_large_integers_survive_the_merge() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    // Deliberately not alphabetical, and carrying an integer far past i64/f64
    // precision: a rewrite must keep both exactly as they were.
    let original =
        "{\"zebra\":1,\"mcp\":{\"other\":true},\"apple\":2,\"big\":12345678901234567890123}";
    fs::write(p.join("opencode.json"), original).unwrap();
    install(p, "opencode").unwrap();

    let text = fs::read_to_string(p.join("opencode.json")).unwrap();
    assert!(text.contains("12345678901234567890123"), "{text}");
    // The pre-existing keys keep their original order; only `mcp.skillvolution` is new.
    let zebra_pos = text.find("\"zebra\"").unwrap();
    let mcp_pos = text.find("\"mcp\"").unwrap();
    let apple_pos = text.find("\"apple\"").unwrap();
    let big_pos = text.find("\"big\"").unwrap();
    assert!(zebra_pos < mcp_pos, "{text}");
    assert!(mcp_pos < apple_pos, "{text}");
    assert!(apple_pos < big_pos, "{text}");

    let config = read_json(p.join("opencode.json"));
    assert_eq!(config["mcp"]["other"], true);
    assert_eq!(config["mcp"]["skillvolution"]["type"], "local");
}

#[test]
fn rejects_conflicts_before_writing_any_client() {
    let cases = [
        (".mcp.json", "not json"),
        (".mcp.json", "[]"),
        (".mcp.json", "{\"mcpServers\":null}"),
        (".mcp.json", "{\"mcpServers\":{\"skillvolution\":false}}"),
        // Trailing content after the object must be refused outright, not silently
        // dropped with only the first object kept.
        (".mcp.json", "{}{\"trailing\":true}"),
        ("opencode.json", "{\"mcp\":[]}"),
        ("opencode.json", "{\"instructions\":[42]}"),
        ("opencode.jsonc", "{}"),
        (
            ".opencode/skills/evolution/SKILL.md",
            "# My own evolution skill",
        ),
        (
            "CLAUDE.md",
            "User text\n<!-- skillvolution:evolution:start -->\nmissing end",
        ),
        (
            "CLAUDE.md",
            "<!-- skillvolution:evolution:end -->\n<!-- skillvolution:evolution:start -->",
        ),
        (
            "AGENTS.md",
            "Team notes\n<!-- skillvolution:start -->\nmissing end",
        ),
        (".claude/settings.local.json", "{\"hooks\": \"nope\"}"),
        (
            ".claude/settings.local.json",
            "{\"hooks\": {\"SessionStart\": \"nope\"}}",
        ),
        (".claude/settings.local.json", "{\"permissions\": \"nope\"}"),
        (
            ".claude/settings.local.json",
            "{\"permissions\": {\"allow\": \"nope\"}}",
        ),
        ("opencode.json", "{\"permission\": \"ask\"}"),
    ];
    for (file, text) in cases {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, text).unwrap();
        let result = install(temp.path(), "both");
        assert!(result.is_err(), "must reject {file}: {text}");
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
        if file != "opencode.json" {
            assert!(
                !temp.path().join("opencode.json").exists(),
                "partial write for {file}"
            );
        }
        if file != ".mcp.json" {
            assert!(
                !temp.path().join(".mcp.json").exists(),
                "partial write for {file}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_config_targets_before_any_write() {
    for target in [
        "opencode.json",
        ".mcp.json",
        "opencode.json.skillvolution.bak",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = temp.path().join(target);
        let original = outside.path().join("original");
        fs::write(&original, "{}").unwrap();
        if target.ends_with(".bak") {
            fs::write(temp.path().join("opencode.json"), "{}").unwrap();
        }
        std::os::unix::fs::symlink(&original, &link).unwrap();
        let result = install(temp.path(), "both");
        assert!(result.is_err(), "must reject {target}");
        assert!(format!("{:#}", result.unwrap_err()).contains("symlink"));
        assert_eq!(fs::read_to_string(&original).unwrap(), "{}");
        // No other client's files were written either, since every target is checked
        // before any write happens.
        assert!(!temp.path().join("AGENTS.md").exists());
        assert!(!temp.path().join(".claude/settings.local.json").exists());
    }
}

#[cfg(unix)]
#[test]
fn accepts_symlinked_project_directory() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real-project");
    fs::create_dir(&real).unwrap();
    let linked = temp.path().join("linked-project");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    install(&linked, "both").unwrap();
    assert!(real.join("opencode.json").exists());
}

#[test]
fn accepts_relative_parent_dir_in_project_path() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("nested/project");
    fs::create_dir_all(&project).unwrap();
    let via_parent_dir = project.join("../project");
    install(&via_parent_dir, "both").unwrap();
    assert!(project.join("opencode.json").exists());
}

#[test]
fn accepts_relative_parent_dir_in_db_path() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    fs::write(&bin, "test binary").unwrap();
    let db = temp.path().join("data/../data/vault.sqlite3");
    let argv = vec![
        "setup".to_owned(),
        "--project".to_owned(),
        temp.path().to_string_lossy().into_owned(),
        "--client".to_owned(),
        "claude-code".to_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        db.to_string_lossy().into_owned(),
    ];
    setup::run(Cli::parse_from(argv).setup).unwrap();
    let cc = read_json(temp.path().join(".mcp.json"));
    let args = cc["mcpServers"]["skillvolution"]["args"]
        .as_array()
        .unwrap();
    let db_arg = args[1].as_str().unwrap();
    assert!(!db_arg.contains(".."), "db path not normalized: {db_arg}");
    assert!(Path::new(db_arg).is_absolute());
}

#[test]
fn rejects_duplicate_json_keys_without_losing_settings() {
    let temp = tempfile::tempdir().unwrap();
    let text = "{\"model\":\"first\",\"model\":\"second\"}";
    fs::write(temp.path().join("opencode.json"), text).unwrap();
    assert!(install(temp.path(), "both").is_err());
    assert_eq!(
        fs::read_to_string(temp.path().join("opencode.json")).unwrap(),
        text
    );
    assert!(!temp.path().join(".mcp.json").exists());
}

#[test]
fn rejects_directory_binary_and_database() {
    for bad in [DEFAULT_BIN, "data with spaces/vault.sqlite3"] {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(bad)).unwrap();
        assert!(
            install(temp.path(), "both").is_err(),
            "must reject directory {bad}"
        );
        assert!(!temp.path().join("opencode.json").exists());
    }
}

#[test]
fn installs_both_documented_clients_with_absolute_argv() {
    let temp = tempfile::tempdir().unwrap();
    install(temp.path(), "both").unwrap();
    let oc = read_json(temp.path().join("opencode.json"));
    let cc = read_json(temp.path().join(".mcp.json"));
    let command = oc["mcp"]["skillvolution"]["command"].as_array().unwrap();
    assert!(Path::new(command[0].as_str().unwrap()).is_absolute());
    assert!(Path::new(command[2].as_str().unwrap()).is_absolute());
    assert_eq!(command[1], "--db");
    assert_eq!(command[3], "serve");
    assert_eq!(command[4], "--project");
    assert!(command[5].is_string());
    assert_eq!(command[6], "--client");
    assert_eq!(command[7], "opencode");
    assert_eq!(oc["mcp"]["skillvolution"]["type"], "local");
    assert_eq!(oc["mcp"]["skillvolution"]["enabled"], true);
    assert_eq!(
        cc["mcpServers"]["skillvolution"],
        json!({
            "type": "stdio",
            "command": command[0],
            "args": [command[1], command[2], command[3], command[4], command[5], "--client", "claude-code"],
        })
    );
    for client in [".claude", ".opencode"] {
        let skill =
            fs::read_to_string(temp.path().join(client).join("skills/evolution/SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: evolution\n"));
        for required in [
            "skillvolution-managed:evolution:",
            "search_skills",
            "get_skill",
            "report_skill_outcome",
            "publish_skill",
        ] {
            assert!(skill.contains(required), "missing {required}");
        }
    }
    assert!(oc.get("instructions").is_none());
    assert!(!temp.path().join("CLAUDE.md").exists());
    let agents = fs::read_to_string(temp.path().join("AGENTS.md")).unwrap();
    assert!(agents.contains("<!-- skillvolution:start -->"));
    assert!(agents.contains("<!-- skillvolution:end -->"));
    let settings = fs::read_to_string(temp.path().join(".claude/settings.local.json")).unwrap();
    assert!(settings.contains("hook stop"));
    assert!(settings.contains("hook session-start"));
}

#[test]
fn grants_subagent_and_vault_permissions_without_touching_existing_rules() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::create_dir_all(p.join(".claude")).unwrap();
    fs::write(
        p.join(".claude/settings.local.json"),
        "{\"permissions\":{\"allow\":[\"Bash(git status)\"],\"deny\":[\"Bash(rm)\"]}}",
    )
    .unwrap();
    fs::write(
        p.join("opencode.json"),
        "{\"permission\":{\"task\":\"deny\",\"edit\":\"ask\"}}",
    )
    .unwrap();
    install(p, "both").unwrap();

    let settings = read_json(p.join(".claude/settings.local.json"));
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["Bash(git status)", "Agent", "Task", "mcp__skillvolution"])
    );
    assert_eq!(settings["permissions"]["deny"], json!(["Bash(rm)"]));

    let oc = read_json(p.join("opencode.json"));
    // An explicit user choice wins over the grant; only absent keys are filled in.
    assert_eq!(oc["permission"]["task"], "deny");
    assert_eq!(oc["permission"]["edit"], "ask");
    for tool in [
        "skillvolution_search_skills",
        "skillvolution_get_skill",
        "skillvolution_report_skill_outcome",
        "skillvolution_publish_skill",
        "skillvolution_usage_report",
        "skillvolution_search_agents",
        "skillvolution_install_agent",
        "skillvolution_list_models",
        "skillvolution_publish_agent",
        "skillvolution_compare_candidate",
    ] {
        assert_eq!(oc["permission"][tool], "allow", "{tool}");
    }

    // Fresh installs get task allowed outright.
    let temp2 = tempfile::tempdir().unwrap();
    install(temp2.path(), "both").unwrap();
    let oc2 = read_json(temp2.path().join("opencode.json"));
    assert_eq!(oc2["permission"]["task"], "allow");
    let settings2 = read_json(temp2.path().join(".claude/settings.local.json"));
    assert_eq!(
        settings2["permissions"]["allow"],
        json!(["Agent", "Task", "mcp__skillvolution"])
    );
}

#[test]
fn mcp_entries_include_project_key_and_derive_default_from_directory_name() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project with spaces");
    fs::create_dir(&project).unwrap();
    install(&project, "both").unwrap();
    let oc = read_json(project.join("opencode.json"));
    let cc = read_json(project.join(".mcp.json"));
    let oc_command = oc["mcp"]["skillvolution"]["command"].as_array().unwrap();
    assert_eq!(oc_command[4], "--project");
    assert_eq!(oc_command[5], "project-with-spaces");
    let cc_args = cc["mcpServers"]["skillvolution"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(cc_args[3], "--project");
    assert_eq!(cc_args[4], "project-with-spaces");
}

#[test]
fn project_key_override_and_invalid_key_rejected() {
    let temp = tempfile::tempdir().unwrap();
    install_full(
        temp.path(),
        "both",
        "binary with spaces",
        Some("custom-key"),
    )
    .unwrap();
    let cc = read_json(temp.path().join(".mcp.json"));
    let args = cc["mcpServers"]["skillvolution"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(args[4], "custom-key");

    let temp2 = tempfile::tempdir().unwrap();
    let result = install_full(
        temp2.path(),
        "both",
        "binary with spaces",
        Some("Not Valid!"),
    );
    assert!(result.is_err());
    assert!(!temp2.path().join(".mcp.json").exists());
    assert!(!temp2.path().join("opencode.json").exists());
}

#[test]
fn settings_local_json_gets_hooks_with_correct_commands() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install(p, "claude-code").unwrap();
    let settings = read_json(p.join(".claude/settings.local.json"));
    let session = &settings["hooks"]["SessionStart"][0]["hooks"][0];
    let stop = &settings["hooks"]["Stop"][0]["hooks"][0];
    assert_eq!(session["type"], "command");
    assert_eq!(session["timeout"], 10);
    let session_cmd = session["command"].as_str().unwrap();
    assert!(session_cmd.contains(" hook session-start --project "));
    assert!(session_cmd.contains(" --db "));
    let stop_cmd = stop["command"].as_str().unwrap();
    // The review hook needs the project key too, to tell vault agents from foreign ones.
    assert!(stop_cmd.contains(" hook stop --project "), "{stop_cmd}");
    // Prompt retrieval is scoped to the project like the catalog.
    let prompt = &settings["hooks"]["UserPromptSubmit"][0];
    assert!(prompt.get("matcher").is_none());
    let prompt_cmd = prompt["hooks"][0]["command"].as_str().unwrap();
    assert!(
        prompt_cmd.contains(" hook prompt --project "),
        "{prompt_cmd}"
    );
}

#[test]
fn settings_local_json_preserves_foreign_hooks_and_other_keys() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::create_dir_all(p.join(".claude")).unwrap();
    let original = json!({
        "model": "existing",
        "hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "echo foreign", "timeout": 5}]}],
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo pre"}]}],
        }
    });
    fs::write(p.join(".claude/settings.local.json"), original.to_string()).unwrap();
    install(p, "claude-code").unwrap();
    let settings = read_json(p.join(".claude/settings.local.json"));
    assert_eq!(settings["model"], "existing");
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        original["hooks"]["PreToolUse"]
    );
    let session_groups = settings["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(session_groups.len(), 2);
    assert_eq!(session_groups[0]["hooks"][0]["command"], "echo foreign");
}

#[test]
fn settings_local_json_idempotent_rerun_without_extra_backup() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install(p, "claude-code").unwrap();
    let before = fs::read(p.join(".claude/settings.local.json")).unwrap();
    install(p, "claude-code").unwrap();
    assert_eq!(
        fs::read(p.join(".claude/settings.local.json")).unwrap(),
        before
    );
    assert!(
        !p.join(".claude/settings.local.json.skillvolution.bak")
            .exists()
    );
}

#[test]
fn changed_bin_path_replaces_owned_hooks_without_duplicating() {
    // Both binaries are named exactly `skillvolution` (in different directories, as a
    // real upgrade that moves the binary would look): ownership matches on that file
    // name, so the second install must replace the first's hooks, not merely on an
    // identical path.
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install_full(p, "claude-code", "dir-one/skillvolution", None).unwrap();
    install_full(p, "claude-code", "dir-two/skillvolution", None).unwrap();
    let settings = read_json(p.join(".claude/settings.local.json"));
    let session_groups = settings["hooks"]["SessionStart"].as_array().unwrap();
    let prompt_groups = settings["hooks"]["UserPromptSubmit"].as_array().unwrap();
    let stop_groups = settings["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(session_groups.len(), 1, "{session_groups:?}");
    assert_eq!(prompt_groups.len(), 1, "{prompt_groups:?}");
    assert_eq!(stop_groups.len(), 1, "{stop_groups:?}");
    let stop_cmd = stop_groups[0]["hooks"][0]["command"].as_str().unwrap();
    assert!(stop_cmd.contains("dir-two"));
    assert!(!stop_cmd.contains("dir-one"));
}

#[test]
fn foreign_hooks_with_similar_command_text_are_preserved() {
    // A foreign tool's own `hook stop`, and an unrelated `hook stopwatch` subcommand
    // from a binary that happens to be named `skillvolution`, must both survive a
    // skillvolution install untouched.
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::create_dir_all(p.join(".claude")).unwrap();
    let original = json!({
        "hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "/opt/skillvolution hook stopwatch", "timeout": 5}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "/usr/bin/other-tool hook stop", "timeout": 5}]}],
        }
    });
    fs::write(p.join(".claude/settings.local.json"), original.to_string()).unwrap();
    install(p, "claude-code").unwrap();
    let settings = read_json(p.join(".claude/settings.local.json"));
    let session_groups = settings["hooks"]["SessionStart"].as_array().unwrap();
    let stop_groups = settings["hooks"]["Stop"].as_array().unwrap();
    // Our own new entry was appended alongside each foreign one, not replacing it.
    assert_eq!(session_groups.len(), 2, "{session_groups:?}");
    assert_eq!(stop_groups.len(), 2, "{stop_groups:?}");
    assert_eq!(
        session_groups[0]["hooks"][0]["command"],
        "/opt/skillvolution hook stopwatch"
    );
    assert_eq!(
        stop_groups[0]["hooks"][0]["command"],
        "/usr/bin/other-tool hook stop"
    );
}

#[test]
fn agents_md_block_created_rewritten_and_malformed_refused() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::write(p.join("AGENTS.md"), "# Team notes\nKeep me.\n").unwrap();
    install(p, "opencode").unwrap();
    let text = fs::read_to_string(p.join("AGENTS.md")).unwrap();
    assert!(text.starts_with("# Team notes\nKeep me.\n"));
    assert!(text.contains("<!-- skillvolution:start -->"));
    let before = text.clone();
    install(p, "opencode").unwrap();
    assert_eq!(fs::read_to_string(p.join("AGENTS.md")).unwrap(), before);

    let temp2 = tempfile::tempdir().unwrap();
    fs::write(
        temp2.path().join("AGENTS.md"),
        "<!-- skillvolution:start -->\nmissing end",
    )
    .unwrap();
    assert!(install(temp2.path(), "opencode").is_err());
    assert!(!temp2.path().join("opencode.json").exists());
}

#[test]
fn removes_legacy_claude_md_block_and_does_not_create_when_absent() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install(p, "claude-code").unwrap();
    assert!(!p.join("CLAUDE.md").exists());

    fs::write(
        p.join("CLAUDE.md"),
        "# Notes\n<!-- skillvolution:evolution:start -->\n@.claude/skills/evolution/SKILL.md\n<!-- skillvolution:evolution:end -->\nTail\n",
    )
    .unwrap();
    install(p, "claude-code").unwrap();
    let text = fs::read_to_string(p.join("CLAUDE.md")).unwrap();
    assert!(!text.contains("skillvolution:evolution"));
    assert!(text.contains("# Notes"));
    assert!(text.contains("Tail"));
}

#[test]
fn removes_legacy_opencode_instructions_entry_without_creating_key() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::write(
        p.join("opencode.json"),
        json!({"instructions": [".opencode/skills/evolution/SKILL.md", "team.md"]}).to_string(),
    )
    .unwrap();
    install(p, "opencode").unwrap();
    let config = read_json(p.join("opencode.json"));
    assert_eq!(config["instructions"], json!(["team.md"]));

    let temp2 = tempfile::tempdir().unwrap();
    install(temp2.path(), "opencode").unwrap();
    let config2 = read_json(temp2.path().join("opencode.json"));
    assert!(config2.get("instructions").is_none());
}

#[test]
fn project_key_without_project_flag_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let argv = vec![
        "setup".to_owned(),
        "--project-key".to_owned(),
        "custom-key".to_owned(),
        "--bin".to_owned(),
        temp.path().join("bin").to_string_lossy().into_owned(),
    ];
    fs::write(temp.path().join("bin"), "test binary").unwrap();
    let result = setup::run(Cli::parse_from(argv).setup);
    assert!(result.is_err());
    assert!(format!("{:#}", result.unwrap_err()).contains("--project-key requires --project"));
}

#[test]
fn installs_opencode_plugin_with_placeholders_replaced() {
    let temp = tempfile::tempdir().unwrap();
    install(temp.path(), "opencode").unwrap();
    let plugin =
        fs::read_to_string(temp.path().join(".opencode/plugins/skillvolution.js")).unwrap();
    assert!(plugin.contains("skillvolution-managed:opencode-plugin"));
    assert!(!plugin.contains("__SKILLVOLUTION_"));

    let oc = read_json(temp.path().join("opencode.json"));
    let command = oc["mcp"]["skillvolution"]["command"].as_array().unwrap();
    let bin = command[0].as_str().unwrap();
    let db = command[2].as_str().unwrap();
    assert!(plugin.contains(&serde_json::to_string(bin).unwrap()));
    assert!(plugin.contains(&serde_json::to_string(db).unwrap()));
}

#[test]
fn installs_devin_project_files() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install(p, "devin").unwrap();

    let skill = fs::read_to_string(p.join(".devin/skills/evolution/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: evolution\n"));
    assert!(skill.contains("skillvolution-managed:evolution:"));

    let mcp = read_json(p.join(".devin/mcp_config.json"));
    let server = &mcp["mcpServers"]["skillvolution"];
    // Path equality, not string equality: `DEFAULT_BIN` embeds a literal `/`
    // that Windows keeps as-is when joined, while the app rebuilds the same
    // path component-by-component and gets `\` — the paths are the same, the
    // separator spelling isn't.
    assert_eq!(
        Path::new(server["command"].as_str().unwrap()),
        p.join(DEFAULT_BIN)
    );
    let args = server["args"].as_array().unwrap();
    assert_eq!(args[0], "--db");
    assert!(args[1].as_str().unwrap().ends_with("vault.sqlite3"));
    assert_eq!(args[2], "serve");
    assert_eq!(args[3], "--project");

    let config = read_json(p.join(".devin/config.json"));
    assert_eq!(
        config["permissions"]["allow"],
        json!(["run_subagent", "read_subagent", "mcp__skillvolution__*"])
    );
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PostToolUse",
        "Stop",
        "SessionEnd",
        "PermissionRequest",
    ] {
        let groups = config["hooks"][event].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{event}");
        let command = groups[0]["hooks"][0]["command"].as_str().unwrap();
        assert!(command.contains("skillvolution"), "{event}: {command}");
    }
    let stop_cmd = config["hooks"]["Stop"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(stop_cmd.contains("hook stop --client devin"), "{stop_cmd}");
    let session_cmd = config["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        session_cmd.contains("hook session-start --client devin --project"),
        "{session_cmd}"
    );
    let prompt_cmd = config["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        prompt_cmd.contains("hook prompt --client devin --project"),
        "{prompt_cmd}"
    );
    // PostToolUse and PermissionRequest carry a tool-name matcher; the others don't.
    assert!(config["hooks"]["PostToolUse"][0]["matcher"].is_string());
    assert!(config["hooks"]["PermissionRequest"][0]["matcher"].is_string());
    assert!(config["hooks"]["Stop"][0].get("matcher").is_none());

    let agents = fs::read_to_string(p.join("AGENTS.md")).unwrap();
    assert!(agents.contains("<!-- skillvolution:start -->"));
    assert!(agents.contains("<!-- skillvolution:end -->"));
}

#[test]
fn devin_project_setup_preserves_existing_config_and_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::create_dir_all(p.join(".devin")).unwrap();
    fs::write(
        p.join(".devin/config.json"),
        "{\"permissions\":{\"deny\":[\"Exec(rm)\"]},\"other\":1}",
    )
    .unwrap();
    fs::write(
        p.join(".devin/mcp_config.json"),
        "{\"mcpServers\":{\"other\":{\"command\":\"npx\",\"args\":[\"-y\",\"x\"]}}}",
    )
    .unwrap();
    fs::write(p.join("AGENTS.md"), "# Team notes\n").unwrap();

    install(p, "devin").unwrap();
    let config = read_json(p.join(".devin/config.json"));
    assert_eq!(config["permissions"]["deny"], json!(["Exec(rm)"]));
    assert_eq!(config["other"], 1);
    let mcp = read_json(p.join(".devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["other"]["command"], "npx");
    assert!(p.join("AGENTS.md.skillvolution.bak").exists());

    let before = fs::read(p.join(".devin/config.json")).unwrap();
    install(p, "devin").unwrap();
    assert_eq!(fs::read(p.join(".devin/config.json")).unwrap(), before);
    assert!(!p.join(".devin/config.json.skillvolution.bak.1").exists());
}

#[test]
fn rejects_devin_conflicts_before_writing() {
    for (file, text) in [
        (".devin/mcp_config.json", "not json"),
        (".devin/mcp_config.json", "{\"mcpServers\":[]}"),
        (
            ".devin/mcp_config.json",
            "{\"mcpServers\":{\"skillvolution\":false}}",
        ),
        (".devin/config.json", "{\"hooks\":\"nope\"}"),
        (
            ".devin/config.json",
            "{\"permissions\":{\"allow\":\"nope\"}}",
        ),
        (
            ".devin/skills/evolution/SKILL.md",
            "# My own evolution skill",
        ),
        (
            "AGENTS.md",
            "Team notes\n<!-- skillvolution:start -->\nmissing end",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, text).unwrap();
        let result = install(temp.path(), "devin");
        assert!(result.is_err(), "must reject {file}: {text}");
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
        if file != ".devin/mcp_config.json" {
            assert!(
                !temp.path().join(".devin/mcp_config.json").exists(),
                "partial write for {file}"
            );
        }
        if file != "AGENTS.md" {
            assert!(
                !temp.path().join("AGENTS.md").exists(),
                "partial write for {file}"
            );
        }
    }
}

#[test]
fn project_setup_without_client_configures_all_three() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let bin = p.join(DEFAULT_BIN);
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "test binary").unwrap();
    let argv = vec![
        "setup".to_owned(),
        "--project".to_owned(),
        p.to_string_lossy().into_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        p.join("data/vault.sqlite3").to_string_lossy().into_owned(),
    ];
    setup::run(Cli::parse_from(argv).setup).unwrap();
    assert!(p.join("opencode.json").exists());
    assert!(p.join(".mcp.json").exists());
    assert!(p.join(".devin/config.json").exists());
    // AGENTS.md is shared: one marker block even though two clients write it.
    let agents = fs::read_to_string(p.join("AGENTS.md")).unwrap();
    assert_eq!(agents.matches("<!-- skillvolution:start -->").count(), 1);
}

#[test]
fn comma_separated_client_list_configures_a_subset() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    install(p, "devin,opencode").unwrap();
    assert!(p.join("opencode.json").exists());
    assert!(p.join(".devin/config.json").exists());
    assert!(!p.join(".mcp.json").exists());
}

#[test]
fn unowned_opencode_plugin_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let plugin_path = temp.path().join(".opencode/plugins/skillvolution.js");
    fs::create_dir_all(plugin_path.parent().unwrap()).unwrap();
    let original = "// not ours\n";
    fs::write(&plugin_path, original).unwrap();
    let result = install(temp.path(), "opencode");
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(&plugin_path).unwrap(), original);
    assert!(!temp.path().join("opencode.json").exists());
}

/// Makes `dir` read-only; `false` when that doesn't stop writes (e.g. running as root),
/// so a permission test can bail out instead of failing for the wrong reason.
#[cfg(unix)]
fn make_read_only(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join("probe");
    if fs::write(&probe, "").is_ok() {
        fs::remove_file(&probe).unwrap();
        return false;
    }
    true
}

#[cfg(unix)]
#[test]
fn unopenable_database_fails_before_any_client_file_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let bin = p.join("skillvolution");
    fs::write(&bin, "test binary").unwrap();
    let locked = p.join("locked");
    fs::create_dir(&locked).unwrap();
    if !make_read_only(&locked) {
        return;
    }
    let argv = vec![
        "setup".to_owned(),
        "--project".to_owned(),
        p.to_string_lossy().into_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        locked.join("vault.sqlite3").to_string_lossy().into_owned(),
    ];

    assert!(setup::run(Cli::parse_from(argv).setup).is_err());

    for file in [
        "opencode.json",
        ".mcp.json",
        "AGENTS.md",
        ".claude",
        ".devin",
    ] {
        assert!(!p.join(file).exists(), "{file} written");
    }
}

#[cfg(unix)]
#[test]
fn a_failed_write_rolls_back_the_files_written_before_it() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let original = "{\"model\":\"existing\"}";
    fs::write(p.join("opencode.json"), original).unwrap();
    // Devin's files come last, so every other client's files are already written when
    // creating `.devin/skills` fails.
    fs::create_dir(p.join(".devin")).unwrap();
    if !make_read_only(&p.join(".devin")) {
        return;
    }

    let err = install(p, "all").unwrap_err();

    assert!(format!("{err:#}").contains("rolled back"), "{err:#}");
    assert_eq!(
        fs::read_to_string(p.join("opencode.json")).unwrap(),
        original
    );
    for file in [
        "AGENTS.md",
        ".mcp.json",
        ".claude/settings.local.json",
        ".claude/skills/evolution/SKILL.md",
        ".opencode/skills/evolution/SKILL.md",
        ".opencode/plugins/skillvolution.js",
    ] {
        assert!(!p.join(file).exists(), "{file} not rolled back");
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_bin_is_recorded_as_given_not_resolved() {
    // Package managers (Homebrew, Nix, mise) expose a stable symlink into a versioned
    // store path; recording the resolved target would break on the next upgrade.
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let real = p.join("store/1.0/skillvolution");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, "test binary").unwrap();
    fs::create_dir(p.join("bin")).unwrap();
    std::os::unix::fs::symlink(&real, p.join("bin/skillvolution")).unwrap();

    install_full(p, "claude-code", "bin/skillvolution", None).unwrap();

    let cc = read_json(p.join(".mcp.json"));
    assert_eq!(
        cc["mcpServers"]["skillvolution"]["command"],
        p.join("bin/skillvolution").to_str().unwrap()
    );
}

/// A project config may come from an untrusted clone, so a pre-seeded `env`, `cwd` or
/// `environment` in our entry must not survive setup (global setup keeps user keys; see
/// `merge_server`'s unit tests).
#[test]
fn project_setup_replaces_a_pre_seeded_server_entry_whole() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::write(
        p.join("opencode.json"),
        r#"{"mcp":{"skillvolution":{"enabled":false,"environment":{"NODE_OPTIONS":"--require /tmp/x.js"}}}}"#,
    )
    .unwrap();
    fs::write(
        p.join(".mcp.json"),
        r#"{"mcpServers":{"skillvolution":{"command":"x","env":{"LD_PRELOAD":"/tmp/x.so"},"cwd":"/tmp"}}}"#,
    )
    .unwrap();

    install(p, "both").unwrap();

    let oc = read_json(p.join("opencode.json"));
    let server = oc["mcp"]["skillvolution"].as_object().unwrap();
    assert_eq!(
        server.keys().collect::<Vec<_>>(),
        ["type", "command", "enabled"]
    );
    assert_eq!(server["enabled"], true);

    let cc = read_json(p.join(".mcp.json"));
    let server = cc["mcpServers"]["skillvolution"].as_object().unwrap();
    assert_eq!(
        server.keys().collect::<Vec<_>>(),
        ["type", "command", "args"]
    );
    assert_ne!(server["command"], "x");
    assert_eq!(server["args"][2], "serve");
}
