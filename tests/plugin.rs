//! OpenCode plugin: end-to-end coverage of the `--project` propagation bug fix (a
//! project-mode setup must pass the same project key to the plugin's catalog lookup that
//! the MCP server itself was started with), a syntax sanity check on the installed
//! file, and runs of the plugin's catalog, prompt-suggestion, review and delegation hooks
//! under `node`, once through a harness that loads it the way OpenCode 1.x does and once
//! the way OpenCode 2.x does. Placeholder-substitution and node-syntax unit tests live in
//! `src/setup/plugin.rs`, next to the code they test.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

/// Runs `skillvolution setup ARGS` as a child process with HOME, the config directories
/// and an empty PATH inside `sandbox`, so it never reads the developer's config or runs
/// the host's client CLIs (setup runs `<cli> --version` for every client it configures).
fn setup_in(sandbox: &Path, args: &[String]) {
    let empty_path = sandbox.join("empty-path");
    fs::create_dir_all(&empty_path).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_skillvolution"))
        .arg("setup")
        .args(args)
        .env("HOME", sandbox.join("home"))
        .env("APPDATA", sandbox.join("home/AppData"))
        .env("XDG_CONFIG_HOME", sandbox.join("home/xdg-config"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CLAUDE_PROJECT_DIR")
        .env("PATH", &empty_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs `node --check` on `path`, skipping (not failing) when `node` isn't on PATH.
fn assert_valid_js(path: &Path) {
    let output = match Command::new("node").arg("--check").arg(path).output() {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping node --check: node not found on PATH");
            return;
        }
        Err(error) => panic!("run node --check: {error}"),
    };
    assert!(
        output.status.success(),
        "node --check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn project_mode_plugin_gets_the_same_project_key_as_the_mcp_server() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path();
    let bin = project.join("skillvolution");
    fs::write(&bin, "test binary").unwrap();
    let db = project.join("vault.sqlite3");

    let argv = vec![
        "--project".to_owned(),
        project.to_string_lossy().into_owned(),
        "--project-key".to_owned(),
        "custom-key".to_owned(),
        "--client".to_owned(),
        "opencode".to_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        db.to_string_lossy().into_owned(),
    ];
    let sandbox = tempfile::tempdir().unwrap();
    setup_in(sandbox.path(), &argv);

    let plugin_path = project.join(".opencode/plugins/skillvolution.js");
    let plugin = fs::read_to_string(&plugin_path).unwrap();
    // The MCP server (opencode.json's `serve --project custom-key`) and the plugin's
    // catalog lookup must agree on the project, or the injected catalog can silently
    // come from a different project than the one the tools operate on.
    assert!(
        plugin.contains("const PROJECT_KEY = \"custom-key\";"),
        "{plugin}"
    );
    assert_valid_js(&plugin_path);
}

#[test]
fn global_mode_plugin_leaves_project_key_null_for_runtime_detection() {
    let home = tempfile::tempdir().unwrap();
    let xdg_config = home.path().join("xdg-config");
    let empty_path = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let bin = workspace.path().join("skillvolution");
    fs::write(&bin, "test binary").unwrap();
    let db = workspace.path().join("vault.sqlite3");

    let output: Output = Command::new(env!("CARGO_BIN_EXE_skillvolution"))
        .arg("--db")
        .arg(&db)
        .arg("setup")
        .arg("--bin")
        .arg(&bin)
        .arg("--client")
        .arg("opencode")
        .env("HOME", home.path())
        // Isolate %APPDATA% (Devin's config dir on Windows) from the host.
        .env("APPDATA", home.path().join("AppData"))
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("PATH", empty_path.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let plugin_path = xdg_config.join("opencode/plugins/skillvolution.js");
    let plugin = fs::read_to_string(&plugin_path).unwrap();
    assert!(plugin.contains("const PROJECT_KEY = null;"), "{plugin}");
    assert_valid_js(&plugin_path);
}

/// The driver for `plugin_injects_prompt_suggestions_and_treats_get_skill_as_work`: loads
/// the plugin the way OpenCode 1.x does (`readV1Plugin` in detect mode, then the legacy
/// named-export fallback), runs it with a fake OpenCode client ("child" is a subagent of
/// "top") and prints each session's system prompt as JSON.
#[cfg(unix)]
const PLUGIN_DRIVER: &str = r#"
const mod = await import(process.argv[2]);
// OpenCode 2.x rejects anything but a default definition, so the file must carry no
// other export for 1.x to pick up instead.
if (JSON.stringify(Object.keys(mod)) !== '["default"]') throw new Error(`exports: ${Object.keys(mod)}`);
// OpenCode 1.x (packages/opencode/src/plugin): readV1Plugin(mod, spec, "server", "detect"),
// else every export is a legacy server function.
const loadV1 = (mod) => {
  const value = mod.default;
  const record = value !== null && typeof value === "object" && !Array.isArray(value);
  if (record && ("id" in value || "server" in value || "tui" in value)) {
    if (value.server !== undefined && typeof value.server !== "function") throw new TypeError("invalid server export");
    if (value.tui !== undefined && typeof value.tui !== "function") throw new TypeError("invalid tui export");
    if (value.server !== undefined && value.tui !== undefined) throw new TypeError("server() or tui(), not both");
    if (value.server === undefined) throw new TypeError("must default export an object with server()");
    // A path plugin must carry an id (resolvePluginId for source "file").
    if (typeof value.id !== "string" || !value.id.trim()) throw new TypeError("Path plugin must export id");
    return [value.server];
  }
  return [...new Set(Object.values(mod))].map((entry) => {
    if (typeof entry === "function") return entry;
    if (entry && typeof entry === "object" && typeof entry.server === "function") return entry.server;
    throw new TypeError("Plugin export is not a function");
  });
};
const servers = loadV1(mod);
if (servers.length !== 1) throw new Error(`expected one server plugin, got ${servers.length}`);
const [SkillvolutionPlugin] = servers;
const client = {
  app: { log: async () => {} },
  session: {
    get: async ({ path: { id } }) => ({
      data: { parentID: { child: "top", c2: "m2", c3: "e2", c4: "l2", c5: "r5", c6: "p6" }[id] },
    }),
  },
};
// The plugin looks for project agents in the worktree (the repository root), not in
// the directory the session happens to run in.
const hooks = await SkillvolutionPlugin({
  client,
  directory: process.cwd() + "/sub",
  worktree: process.cwd(),
});
const system = async (sessionID) => {
  const output = { system: [] };
  await hooks["experimental.chat.system.transform"]({ sessionID }, output);
  return output.system;
};
const message = (sessionID, text) =>
  hooks["chat.message"]({ sessionID }, { message: {}, parts: [{ type: "text", text }] });

await message("top", "fix the flaky cargo tests");
const top = await system("top");
await message("child", "delegated task text");
const child = await system("child");
await hooks["tool.execute.after"]({ tool: "skillvolution_get_skill", sessionID: "top" });
hooks.event({ event: { type: "session.idle", properties: { sessionID: "top" } } });
await new Promise((resolve) => setTimeout(resolve, 100));
const after = await system("top");
const idle = async (sessionID) => {
  hooks.event({ event: { type: "session.idle", properties: { sessionID } } });
  await new Promise((resolve) => setTimeout(resolve, 100));
  return system(sessionID);
};
await hooks["tool.execute.after"]({ tool: "task", sessionID: "u", args: { subagent_type: "unmanaged" } });
const unmanaged = await idle("u");
// A leftover managed copy of a retired built-in agent owes no report.
await hooks["tool.execute.after"]({ tool: "task", sessionID: "sv", args: { subagent_type: "sv-mid" } });
const retired = await idle("sv");
await hooks["tool.execute.after"]({ tool: "task", sessionID: "m", args: { subagent_type: "reviewer" } });
const managed = await idle("m");
await hooks["tool.execute.after"]({ tool: "task", sessionID: "g", args: { subagent_type: "global-reviewer" } });
const global = await idle("g");
// A subagent's own report must not mark the parent reviewed: the delegation is still owed.
await hooks["tool.execute.after"]({ tool: "task", sessionID: "m2", args: { subagent_type: "reviewer" } });
await hooks["tool.execute.after"]({ tool: "task", sessionID: "m2", args: { subagent_type: "global-reviewer" } });
await hooks["tool.execute.after"]({ tool: "task", sessionID: "m2", args: { subagent_type: "reviewer" } });
await hooks["tool.execute.after"]({ tool: "skillvolution_report_skill_outcome", sessionID: "c2" });
const childReported = await idle("m2");
// Reporting from the parent clears the reminder and the delegated list.
await hooks["tool.execute.after"]({ tool: "skillvolution_report_skill_outcome", sessionID: "m2" });
const parentReported = await system("m2");
// A subagent's edits count toward the parent; its skill loads do not.
await hooks["tool.execute.after"]({ tool: "edit", sessionID: "c3" });
const childEdit = await idle("e2");
await hooks["tool.execute.after"]({ tool: "skillvolution_get_skill", sessionID: "c4" });
const childLoad = await idle("l2");
// Work after a review within the same turn is still owed.
await hooks["tool.execute.after"]({ tool: "skillvolution_report_skill_outcome", sessionID: "o1" });
await hooks["tool.execute.after"]({ tool: "edit", sessionID: "o1" });
const workAfterReview = await idle("o1");
// Work before a review in the same turn is settled.
await hooks["tool.execute.after"]({ tool: "edit", sessionID: "o2" });
await hooks["tool.execute.after"]({ tool: "skillvolution_report_skill_outcome", sessionID: "o2" });
const workBeforeReview = await idle("o2");
// Publishing an agent is a review too.
await hooks["tool.execute.after"]({ tool: "edit", sessionID: "o3" });
await hooks["tool.execute.after"]({ tool: "skillvolution_publish_agent", sessionID: "o3" });
const workBeforeAgentPublish = await idle("o3");
// A child's session.error must not clear the parent's pending work.
await hooks["tool.execute.after"]({ tool: "edit", sessionID: "p6" });
hooks.event({ event: { type: "session.error", properties: { sessionID: "c6" } } });
await new Promise((resolve) => setTimeout(resolve, 100));
const childError = await idle("p6");
// A managed agent marker must follow the frontmatter and match the file stem.
await hooks["tool.execute.after"]({ tool: "task", sessionID: "bad1", args: { subagent_type: "misplaced" } });
const misplaced = await idle("bad1");
await hooks["tool.execute.after"]({ tool: "task", sessionID: "bad2", args: { subagent_type: "wrongid" } });
const wrongId = await idle("bad2");
// A subagent's own delegation is not the top-level session's: not recorded.
await hooks["tool.execute.after"]({ tool: "task", sessionID: "child", args: { subagent_type: "nested" } });
// A hook that gets garbage must not throw.
let threw = false;
try {
  await hooks["tool.execute.after"]({});
  await hooks["tool.execute.after"]({ tool: "edit" });
  await hooks["chat.message"]({ sessionID: "z" }, undefined);
  hooks.event({ event: undefined });
} catch { threw = true; }
// Non-git project: worktree "/" falls back to directory.
const rooted = await SkillvolutionPlugin({ client, directory: process.cwd() + "/nogit", worktree: "/" });
await rooted["tool.execute.after"]({ tool: "task", sessionID: "n1", args: { subagent_type: "nogit-agent" } });
rooted.event({ event: { type: "session.idle", properties: { sessionID: "n1" } } });
await new Promise((resolve) => setTimeout(resolve, 100));
const rootedOut = { system: [] };
await rooted["experimental.chat.system.transform"]({ sessionID: "n1" }, rootedOut);
const nonGit = rootedOut.system;
console.log(JSON.stringify({ workAfterReview, workBeforeReview, workBeforeAgentPublish, childError, misplaced, wrongId, threw, nonGit, top, child, after, unmanaged, retired, managed, global, childReported, parentReported, childEdit, childLoad }));
"#;

/// Installs the plugin with a fake `skillvolution` binary (prints `CATALOG` for
/// `hook session-start`, `SUGGESTED` for `hook prompt`, saving its stdin), lays out the
/// managed and unmanaged agent fixtures, and runs `driver` in `node` on a `.mjs` copy of
/// the installed file. Returns the project directory and the JSON the driver printed, or
/// `None` (the caller skips) when `node` isn't on PATH. Unix-only for the `#!/bin/sh`
/// fake binary.
#[cfg(unix)]
fn run_plugin_driver(driver: &str) -> Option<(tempfile::TempDir, serde_json::Value)> {
    use std::os::unix::fs::PermissionsExt;

    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipping plugin run: node not found on PATH");
        return None;
    }
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path();
    let stdin_log = project.join("prompt-stdin.json");
    let bin = project.join("skillvolution");
    let catalog = r#"{"hookSpecificOutput":{"additionalContext":"CATALOG"}}"#;
    let suggested = r#"{"hookSpecificOutput":{"additionalContext":"SUGGESTED"}}"#;
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n\
             *\"hook prompt\"*) cat > '{}'; printf '%s' '{suggested}' ;;\n\
             *\"hook delegation\"*) printf 'delegation %s\\n' \"$(cat)\" >> '{events}' ;;\n\
             *\"hook reminder\"*) printf 'reminder %s\\n' \"$(cat)\" >> '{events}' ;;\n\
             *) printf '%s' '{catalog}' ;;\nesac\n",
            project.join("args.log").display(),
            stdin_log.display(),
            events = project.join("events.log").display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let argv = vec![
        "--project".to_owned(),
        project.to_string_lossy().into_owned(),
        "--client".to_owned(),
        "opencode".to_owned(),
        "--bin".to_owned(),
        bin.to_string_lossy().into_owned(),
        "--db".to_owned(),
        project.join("vault.sqlite3").to_string_lossy().into_owned(),
    ];
    let sandbox = tempfile::tempdir().unwrap();
    setup_in(sandbox.path(), &argv);
    // `.mjs` so node loads the plugin as an ES module wherever it sits.
    let plugin = project.join("plugin.mjs");
    fs::copy(project.join(".opencode/plugins/skillvolution.js"), &plugin).unwrap();
    fs::create_dir_all(project.join("sub")).unwrap();
    let agents = project.join(".opencode/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("reviewer.md"),
        "---\ndescription: x\n---\n<!-- skillvolution-managed:agent:reviewer:v1:abcdef12 -->\nbody\n",
    )
    .unwrap();
    fs::write(
        agents.join("sv-mid.md"),
        "---\ndescription: x\n---\n<!-- skillvolution-managed:agent:sv-mid:v1:abcdef12 -->\nbody\n",
    )
    .unwrap();
    fs::write(
        agents.join("unmanaged.md"),
        "---\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    fs::write(
        agents.join("misplaced.md"),
        "---\ndescription: x\n---\nbody\n<!-- skillvolution-managed:agent:misplaced:v1:abcdef12 -->\n",
    )
    .unwrap();
    fs::write(
        agents.join("wrongid.md"),
        "---\ndescription: x\n---\n<!-- skillvolution-managed:agent:other:v1:abcdef12 -->\nbody\n",
    )
    .unwrap();
    let nogit_agents = project.join("nogit/.opencode/agents");
    fs::create_dir_all(&nogit_agents).unwrap();
    fs::write(
        nogit_agents.join("nogit-agent.md"),
        "---\ndescription: x\n---\n<!-- skillvolution-managed:agent:nogit-agent:v2:abcdef12 -->\nbody\n",
    )
    .unwrap();
    let global_agents = project.join("xdg/opencode/agents");
    fs::create_dir_all(&global_agents).unwrap();
    fs::write(
        global_agents.join("global-reviewer.md"),
        "---\ndescription: x\n---\n<!-- skillvolution-managed:agent:global-reviewer:v1:abcdef12:model=ollama/llama3:8b -->\nbody\n",
    )
    .unwrap();
    let driver_path = project.join("driver.mjs");
    fs::write(&driver_path, driver).unwrap();

    let output = Command::new("node")
        .arg(&driver_path)
        .arg(&plugin)
        .current_dir(project)
        .env("XDG_CONFIG_HOME", project.join("xdg"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = serde_json::from_slice(&output.stdout).unwrap();
    Some((temp, result))
}

/// The arguments of every `hook session-start` the plugin ran (from the fake binary's
/// log), after `--db <path>`.
#[cfg(unix)]
fn session_start_calls(temp: &tempfile::TempDir) -> Vec<String> {
    fs::read_to_string(temp.path().join("args.log"))
        .unwrap()
        .lines()
        .filter_map(|line| {
            line.split_once(" hook session-start")
                .map(|(_, rest)| rest.trim().to_owned())
        })
        .collect()
}

/// The events the plugin recorded through the fake binary (`hook delegation` and `hook
/// reminder`), each as (hook, stdin JSON), sorted: the calls are fire and forget, so
/// they can land in any order. Also checks that every one named `--client opencode` and
/// the setup's project key.
#[cfg(unix)]
fn recorded_events(temp: &tempfile::TempDir) -> Vec<(String, serde_json::Value)> {
    let args = fs::read_to_string(temp.path().join("args.log")).unwrap();
    let calls: Vec<&str> = args
        .lines()
        .filter(|line| line.contains(" hook delegation") || line.contains(" hook reminder"))
        .collect();
    assert!(
        calls
            .iter()
            .all(|line| line.contains(" --client opencode") && line.contains(" --project ")),
        "{calls:?}"
    );
    let log = fs::read_to_string(temp.path().join("events.log")).unwrap_or_default();
    let mut events: Vec<(String, serde_json::Value)> = log
        .lines()
        .map(|line| {
            let (hook, json) = line.split_once(' ').unwrap();
            (hook.to_owned(), serde_json::from_str(json).unwrap())
        })
        .collect();
    assert_eq!(events.len(), calls.len(), "{events:?} {calls:?}");
    events.sort_by_key(event_order);
    events
}

/// Orders recorded events by hook, then agent, session and model (the JSON key order
/// differs between the plugin and the test).
#[cfg(unix)]
fn event_order((hook, json): &(String, serde_json::Value)) -> (String, String, String, String) {
    let field = |key: &str| json[key].as_str().unwrap_or_default().to_owned();
    (
        hook.clone(),
        field("agent"),
        field("session"),
        field("model"),
    )
}

/// `(hook, stdin)` pairs as `recorded_events` returns them, from (hook, agent or "", session,
/// model) tuples.
#[cfg(unix)]
fn expected_events(
    events: &[(&str, &str, &str, Option<&str>)],
) -> Vec<(String, serde_json::Value)> {
    let mut expected: Vec<(String, serde_json::Value)> = events
        .iter()
        .map(|(hook, agent, session, model)| {
            let mut json = serde_json::json!({ "session": session });
            if !agent.is_empty() {
                json["agent"] = (*agent).into();
            }
            if let Some(model) = model {
                json["model"] = (*model).into();
            }
            ((*hook).to_owned(), json)
        })
        .collect();
    expected.sort_by_key(event_order);
    expected
}

/// A top-level session asks for the full catalog (skills and agents block, after the
/// agent upkeep); a subagent's session asks for the skills only, so a vault agent running
/// there is never invited to delegate.
#[cfg(unix)]
fn assert_child_sessions_get_no_agents_block(temp: &tempfile::TempDir) {
    let calls = session_start_calls(temp);
    let flags = |args: &String| {
        args.split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(
        calls
            .iter()
            .all(|args| flags(args).starts_with(&["--client".into(), "opencode".into()])),
        "{calls:?}"
    );
    let subagent = calls
        .iter()
        .filter(|args| flags(args).contains(&"--subagent".to_owned()))
        .count();
    assert_eq!(subagent, 1, "only the child session: {calls:?}");
    assert!(calls.len() > subagent, "{calls:?}");
}

/// Drives the installed plugin through the OpenCode 1.x loader: a top-level
/// user message gets the skills `hook prompt` printed for it in that turn's system
/// prompt, a subagent's message gets none, and a `get_skill` call counts as work that
/// earns the review reminder once the turn goes idle. Skipped (not failed) when `node`
/// isn't on PATH; unix-only for the `#!/bin/sh` fake binary.
#[cfg(unix)]
#[test]
fn plugin_injects_prompt_suggestions_and_treats_get_skill_as_work() {
    let Some((temp, result)) = run_plugin_driver(PLUGIN_DRIVER) else {
        return;
    };
    let stdin_log = temp.path().join("prompt-stdin.json");
    assert_eq!(result["top"], serde_json::json!(["CATALOG", "SUGGESTED"]));
    assert_eq!(result["child"], serde_json::json!(["CATALOG"]));
    assert_child_sessions_get_no_agents_block(&temp);
    let reminded = result["after"].as_array().unwrap().iter().any(|text| {
        text.as_str().unwrap().starts_with(
            "Skillvolution review: you edited files, loaded vault skills, or delegated",
        )
    });
    assert!(reminded, "{result}");
    let has_reminder = |key: &str| {
        result[key]
            .as_array()
            .unwrap()
            .iter()
            .any(|text| text.as_str().unwrap().starts_with("Skillvolution review:"))
    };
    assert!(!has_reminder("unmanaged"), "{result}");
    assert!(!has_reminder("retired"), "{result}");
    assert!(
        has_reminder("managed") && has_reminder("global"),
        "{result}"
    );
    let reminder_text = |key: &str| {
        result[key]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|text| text.as_str())
            .find(|text| text.starts_with("Skillvolution review:"))
            .map(str::to_owned)
    };
    assert_eq!(
        reminder_text("childReported"),
        Some(format!(
            "{}\nDelegated vault agents to report: reviewer v1, global-reviewer v1.",
            skillvolution::hook::STOP_REASON
        ))
    );
    assert_eq!(
        reminder_text("managed").as_deref(),
        Some(
            format!(
                "{}\nDelegated vault agents to report: reviewer v1.",
                skillvolution::hook::STOP_REASON
            )
            .as_str()
        )
    );
    assert!(reminder_text("parentReported").is_none(), "{result}");
    assert_eq!(
        reminder_text("childEdit").as_deref(),
        Some(skillvolution::hook::STOP_REASON),
        "{result}"
    );
    assert!(reminder_text("childLoad").is_none(), "{result}");
    assert!(has_reminder("workAfterReview"), "{result}");
    assert!(!has_reminder("workBeforeReview"), "{result}");
    assert!(!has_reminder("workBeforeAgentPublish"), "{result}");
    assert!(has_reminder("childError"), "{result}");
    assert!(!has_reminder("misplaced"), "{result}");
    assert!(!has_reminder("wrongId"), "{result}");
    assert_eq!(result["threw"], false);
    assert!(has_reminder("nonGit"), "{result}");
    assert_eq!(
        reminder_text("nonGit").as_deref(),
        Some(
            format!(
                "{}\nDelegated vault agents to report: nogit-agent v2.",
                skillvolution::hook::STOP_REASON
            )
            .as_str()
        )
    );
    let stdin: serde_json::Value = serde_json::from_slice(&fs::read(&stdin_log).unwrap()).unwrap();
    assert_eq!(stdin["prompt"], "fix the flaky cargo tests");
    assert_eq!(stdin["session_id"], "top");
    assert_prompt_names_opencode(&temp);
    // Every top-level delegation is recorded (the binary tells the kinds apart), and
    // every reminder that fired.
    assert_eq!(
        recorded_events(&temp),
        expected_events(&[
            ("delegation", "unmanaged", "u", None),
            ("delegation", "sv-mid", "sv", None),
            ("delegation", "reviewer", "m", None),
            ("delegation", "global-reviewer", "g", None),
            ("delegation", "reviewer", "m2", None),
            ("delegation", "global-reviewer", "m2", None),
            ("delegation", "reviewer", "m2", None),
            ("delegation", "misplaced", "bad1", None),
            ("delegation", "wrongid", "bad2", None),
            ("delegation", "nogit-agent", "n1", None),
            ("reminder", "", "top", None),
            ("reminder", "", "m", None),
            ("reminder", "", "g", None),
            ("reminder", "", "m2", None),
            ("reminder", "", "e2", None),
            ("reminder", "", "o1", None),
            ("reminder", "", "p6", None),
            ("reminder", "", "n1", None),
        ])
    );
}

/// The plugin's `hook prompt` calls name OpenCode, so its suggestions are recorded as
/// OpenCode's.
#[cfg(unix)]
fn assert_prompt_names_opencode(temp: &tempfile::TempDir) {
    let args = fs::read_to_string(temp.path().join("args.log")).unwrap();
    let prompts: Vec<&str> = args
        .lines()
        .filter(|l| l.contains(" hook prompt"))
        .collect();
    assert!(!prompts.is_empty());
    assert!(
        prompts
            .iter()
            .all(|l| l.contains(" hook prompt --client opencode")),
        "{prompts:?}"
    );
}

/// The driver for `plugin_loads_and_works_under_the_opencode_2_loader`: checks the module
/// against OpenCode 2.x's plugin schema (`packages/core/src/plugin/module.ts`: a default
/// export with a string `id` and an `effect` or `setup` function), calls `setup` with a
/// fake promise-plugin context (`session.hook`, `tool.hook`, `event.subscribe`,
/// `session.get`, `location`; "child" is a subagent of "top") and prints each session's
/// system prompt as JSON.
#[cfg(unix)]
const PLUGIN_V2_DRIVER: &str = r#"
const mod = await import(process.argv[2]);
const definition = mod.default;
if (
  definition === null ||
  typeof definition !== "object" ||
  typeof definition.id !== "string" ||
  (typeof definition.effect !== "function" && typeof definition.setup !== "function")
)
  throw new Error("Plugin must export a default definition with an id and an effect or setup function.");
if (typeof definition.setup !== "function") throw new Error("expected the promise (setup) form");

const hooks = new Map(); // "<domain>.<name>" -> callbacks
const register = (domain) => async (name, callback) => {
  const key = `${domain}.${name}`;
  hooks.set(key, [...(hooks.get(key) ?? []), callback]);
  return { dispose: async () => {} };
};
const trigger = async (domain, name, event) => {
  for (const callback of hooks.get(`${domain}.${name}`) ?? []) await callback(event);
  return event;
};
// The event bus: each subscription receives the published events of the types it asked for.
const subscribers = new Set();
let subscribedTypes = null;
const subscribe = (options = {}) => ({
  [Symbol.asyncIterator]() {
    subscribedTypes = options.types ?? null;
    const queue = [];
    let wake;
    let closed = false;
    const push = (event) => {
      if (options.types && !options.types.includes(event.type)) return;
      queue.push(event);
      wake?.();
    };
    const close = () => {
      closed = true;
      subscribers.delete(push);
      wake?.();
    };
    subscribers.add(push);
    options.signal?.addEventListener("abort", close, { once: true });
    return {
      next: async () => {
        while (!queue.length) {
          if (closed) return { done: true, value: undefined };
          await new Promise((resolve) => (wake = resolve));
          wake = undefined;
        }
        return { done: false, value: queue.shift() };
      },
      return: async () => {
        close();
        return { done: true, value: undefined };
      },
    };
  },
});
const publish = async (type, sessionID) => {
  for (const push of subscribers) push({ id: "evt", created: Date.now(), type, data: { sessionID } });
  await new Promise((resolve) => setTimeout(resolve, 100));
};
const parents = { child: "top", c3: "e2", c4: "l2" };
const cwd = process.cwd();
const cleanup = await definition.setup({
  app: { name: "opencode", version: "2.2.5", channel: "latest" },
  // Project agents live at the project root, not the directory the session runs in.
  location: { directory: cwd + "/sub", project: { id: "p", directory: cwd, canonical: cwd } },
  options: {},
  session: {
    hook: register("session"),
    get: async ({ sessionID }) => ({ id: sessionID, parentID: parents[sessionID] }),
  },
  tool: { hook: register("tool") },
  event: { subscribe },
});
await new Promise((resolve) => setTimeout(resolve, 50));

// The system prompt the plugin leaves for `sessionID`'s next model request.
const system = async (sessionID) => {
  const event = { sessionID, agent: "build", model: {}, system: [{ type: "text", text: "BASE" }], messages: [], options: {}, tools: {} };
  await trigger("session", "context", event);
  return event.system.slice(1).map((part) => (part.type === "text" ? part.text : JSON.stringify(part)));
};
const prompt = (sessionID, text) =>
  trigger("session", "prompt", { sessionID, messageID: "m", prompt: { text }, delivery: "steer" });
const tool = (tool, sessionID, input, status = "completed") =>
  trigger("tool", "execute.after", {
    tool,
    sessionID,
    agent: "build",
    messageID: "m",
    id: "call",
    input,
    status,
    ...(status === "error" ? { error: { message: "failed" } } : { result: { content: [] } }),
  });
const idle = async (sessionID) => {
  await publish("session.execution.succeeded", sessionID);
  return system(sessionID);
};

await prompt("top", "fix the flaky cargo tests");
const top = await system("top");
await prompt("child", "delegated task text");
const child = await system("child");
await tool("skillvolution_get_skill", "top", { id: "x" });
const after = await idle("top");
await tool("subagent", "u", { agent: "unmanaged", description: "d", prompt: "p" });
const unmanaged = await idle("u");
await tool("subagent", "m", { agent: "reviewer", description: "d", prompt: "p" });
const managed = await idle("m");
await tool("subagent", "g", { agent: "global-reviewer", description: "d", prompt: "p" });
const global = await idle("g");
// A delegation that failed (e.g. an unknown agent) is not owed a report.
await tool("subagent", "f", { agent: "reviewer", description: "d", prompt: "p" }, "error");
const failedDelegation = await idle("f");
// A per-call model is recorded with the delegation.
await tool("subagent", "sm", { agent: "Explore", model: "ollama/llama3", description: "d", prompt: "p" });
await idle("sm");
// OpenCode 2 renamed apply_patch/multiedit: its `patch` tool edits files too.
await tool("patch", "p2", { patch: "x" });
const patched = await idle("p2");
// A subagent's edits count toward the parent; its skill loads do not.
await tool("edit", "c3", { filePath: "a" });
const childEdit = await idle("e2");
await tool("skillvolution_get_skill", "c4", { id: "x" });
const childLoad = await idle("l2");
// Reporting clears the reminder.
await tool("skillvolution_report_skill_outcome", "m", {});
const reported = await system("m");
// A failed or interrupted turn is not reviewed.
await tool("write", "x1", { filePath: "a" });
await publish("session.execution.failed", "x1");
const failedTurn = await idle("x1");
await tool("write", "x2", { filePath: "a" });
await publish("session.execution.interrupted", "x2");
const interruptedTurn = await idle("x2");
// Deleting a session drops its pending reminder.
await tool("write", "d1", { filePath: "a" });
await publish("session.execution.succeeded", "d1");
await publish("session.deleted", "d1");
const deleted = await system("d1");
// A hook that gets garbage must not throw.
let threw = false;
try {
  await trigger("tool", "execute.after", {});
  await trigger("session", "prompt", { sessionID: "z" });
  await trigger("session", "context", { sessionID: undefined, system: [] });
  for (const push of subscribers) push({ type: "session.deleted" });
} catch { threw = true; }
if (typeof cleanup === "function") await cleanup();
console.log(JSON.stringify({ subscribedTypes, subscribers: subscribers.size, top, child, after, unmanaged, managed, global, failedDelegation, patched, childEdit, childLoad, reported, failedTurn, interruptedTurn, deleted, threw }));
"#;

/// Drives the installed plugin through the OpenCode 2.x loader: the same file that 1.x
/// loads through `server` validates against 2.x's `{id, setup}` schema, and its `setup`
/// injects the catalog (`session.hook("context")`), the prompt's suggestions
/// (`session.hook("prompt")`), and the review reminder after work or a delegation to a
/// managed agent through `subagent`/`agent` (`tool.hook("execute.after")`) once the
/// session's execution succeeds (`event.subscribe`). Skipped (not failed) when `node`
/// isn't on PATH; unix-only for the `#!/bin/sh` fake binary.
#[cfg(unix)]
#[test]
fn plugin_loads_and_works_under_the_opencode_2_loader() {
    let Some((temp, result)) = run_plugin_driver(PLUGIN_V2_DRIVER) else {
        return;
    };
    let reminder = |key: &str| {
        result[key]
            .as_array()
            .unwrap_or_else(|| panic!("{key}: {result}"))
            .iter()
            .filter_map(|text| text.as_str())
            .find(|text| text.starts_with("Skillvolution review:"))
            .map(str::to_owned)
    };
    let delegated = |agents: &str| {
        Some(format!(
            "{}\nDelegated vault agents to report: {agents}.",
            skillvolution::hook::STOP_REASON
        ))
    };
    let mut types: Vec<String> = serde_json::from_value(result["subscribedTypes"].clone()).unwrap();
    types.sort();
    assert_eq!(
        types,
        [
            "session.deleted",
            "session.execution.failed",
            "session.execution.interrupted",
            "session.execution.succeeded",
        ],
        "{result}"
    );
    assert_eq!(result["top"], serde_json::json!(["CATALOG", "SUGGESTED"]));
    assert_eq!(result["child"], serde_json::json!(["CATALOG"]));
    assert_child_sessions_get_no_agents_block(&temp);
    assert_eq!(
        reminder("after").as_deref(),
        Some(skillvolution::hook::STOP_REASON),
        "{result}"
    );
    assert!(reminder("unmanaged").is_none(), "{result}");
    assert_eq!(reminder("managed"), delegated("reviewer v1"), "{result}");
    assert_eq!(
        reminder("global"),
        delegated("global-reviewer v1"),
        "{result}"
    );
    assert!(reminder("failedDelegation").is_none(), "{result}");
    assert!(reminder("patched").is_some(), "{result}");
    assert!(reminder("childEdit").is_some(), "{result}");
    assert!(reminder("childLoad").is_none(), "{result}");
    assert!(reminder("reported").is_none(), "{result}");
    assert!(reminder("failedTurn").is_none(), "{result}");
    assert!(reminder("interruptedTurn").is_none(), "{result}");
    assert_eq!(
        result["deleted"],
        serde_json::json!(["CATALOG"]),
        "{result}"
    );
    assert_eq!(result["threw"], false);
    // The cleanup `setup` returns ends the event subscription.
    assert_eq!(result["subscribers"], 0, "{result}");
    let stdin: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join("prompt-stdin.json")).unwrap()).unwrap();
    assert_eq!(stdin["prompt"], "fix the flaky cargo tests");
    assert_prompt_names_opencode(&temp);
    // The failed delegation is not recorded; the client's own agent carries its model.
    assert_eq!(
        recorded_events(&temp),
        expected_events(&[
            ("delegation", "unmanaged", "u", None),
            ("delegation", "reviewer", "m", None),
            ("delegation", "global-reviewer", "g", None),
            ("delegation", "Explore", "sm", Some("ollama/llama3")),
            ("reminder", "", "top", None),
            ("reminder", "", "m", None),
            ("reminder", "", "g", None),
            ("reminder", "", "p2", None),
            ("reminder", "", "e2", None),
            ("reminder", "", "d1", None),
        ])
    );
}
