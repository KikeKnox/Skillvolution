# Client integrations

`skillvolution setup` wires each agent client to the vault. Run it globally
(once per user, shared by every project) or per project with
`--project DIR`.

```bash
skillvolution setup                          # global, detect + prompt
skillvolution setup --client claude-code,codex
skillvolution setup --project .              # all clients, this project
skillvolution setup --dry-run ...            # preview as unified diffs
skillvolution setup --remove ...             # undo only what setup owns
```

`--client` accepts `all`, `both` (Claude Code + OpenCode), `claude-code`,
`opencode`, `devin`, `codex`, `gemini`, `cursor`. Global setup detects a
client by its executable on `PATH` or an existing config directory;
undetected clients are skipped. Project setup defaults to all clients.
Every hook command has the form `'BIN' --db 'DB' hook <subcommand>` with a
10-second timeout; project setups add `--project 'KEY'` to `session-start` and
`prompt` in every client, and to Claude Code's `stop` (the other clients' stop
hooks get none). A rerun recognizes its own entries by that
command text and rewrites them in their existing slot; a hook group that removing
ours leaves empty is dropped, while any other group — including a foreign one that
was already empty — is kept as is.

Every client also gets four managed skills, each at `skills/<name>/SKILL.md`
under its config directory (`.claude/skills/…`, `.codex/skills/…` and so on in a
project): `evolution`, `skill-evaluation` (the evaluator subagent's rubric), and
`skill-acquisition` (what an agent follows when it lacks know-how), and
`agent-evaluation` (the evaluator's rubric for a vault agent). Each carries
its own marker `skillvolution-managed:<name>:vN`. Where this page says "the skill
file" below, it means all four. The `AGENTS.md`/`GEMINI.md` marker block and the
Cursor rule mention `skill-acquisition`, `skill-evaluation` and `agent-evaluation`.

Retrieval happens in two hooks: `session-start` (a lean note, or the full catalog for
Cursor) and `prompt` (a fixed search reminder, never reading the prompt; see
[architecture.md](architecture.md#prompt-hook)). `prompt` is wired as
`UserPromptSubmit` for Claude Code, Codex, and Devin, `BeforeAgent` for Gemini CLI,
via the plugin's `chat.message` for OpenCode 1.x (`session.hook("prompt")` on 2.x), and not at all for Cursor.

All snippets below come from real `setup --dry-run` output with paths
shortened to `BIN`/`DB`.

> **Security note:** Every project-scope MCP server entry is written whole, discarding any pre-existing `env`, `cwd`, or `url` on that entry; global entries are merged and keep those keys. This prevents malicious pre-seeded MCP configurations in untrusted repositories.

## Where the vault lives

`--db` wins, then `SKILLVOLUTION_DB`, then `vault` in `~/.skillvolution/config.toml`, then
`~/.skillvolution/skills.db` (on Windows under `%USERPROFILE%`). A vault from an earlier
release (`%LOCALAPPDATA%\skillvolution\skills.db` on Windows; elsewhere
`$XDG_DATA_HOME/skillvolution/skills.db`, absolute paths only, else
`~/.local/share/skillvolution/skills.db`) stays in use: the first command that finds it
records its path as `vault`. Global `setup` and `relocate` keep `vault` in step with the
vault they use.

Setup warns (but proceeds) when the database sits on a network filesystem —
SQLite WAL needs local storage.

## Claude Code

**Global** (`$CLAUDE_CONFIG_DIR`, default `~/.claude`):

- `settings.json` — merges hooks and permissions:

```json
{
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command",
      "command": "'BIN' --db 'DB' hook session-start", "timeout": 10}]}],
    "UserPromptSubmit": [{"hooks": [{"type": "command",
      "command": "'BIN' --db 'DB' hook prompt", "timeout": 10}]}],
    "Stop": [{"hooks": [{"type": "command",
      "command": "'BIN' --db 'DB' hook stop", "timeout": 10}]}]
  },
  "permissions": {"allow": ["Agent", "Task", "mcp__skillvolution"]}
}
```

- `skills/evolution/SKILL.md`, `skills/skill-evaluation/SKILL.md`,
  `skills/skill-acquisition/SKILL.md`, `skills/agent-evaluation/SKILL.md` — managed skill files (markers
  `skillvolution-managed:<name>:vN`).
- MCP registration via the `claude` CLI — `~/.claude.json` is never edited:

```bash
claude mcp add-json --scope user skillvolution \
  '{"type":"stdio","command":"BIN","args":["--db","DB","serve","--client","claude-code"]}'
```

  Setup first reads `claude mcp get skillvolution`: a user-scope stdio registration
  whose `Command:` is `BIN` and whose `Args:` are `--db DB serve --client claude-code` is left as is
  (setup prints `skillvolution is already registered with Claude Code; unchanged.`,
  and `--dry-run` shows no `add-json` line). Anything else — missing, another
  scope, command or args, or output in a shape it doesn't recognize — is
  (re-)registered: `add-json`, and on "already exists" `remove` then `add-json`. When Claude
  Code is configured but `claude` is not on `PATH`, `doctor` warns that the registration was
  not checked.

**Project** (`<dir>`): `.mcp.json` gets the same server entry (with
`"--project", "KEY"` before `--client` in `args`), `.claude/settings.local.json` gets the
hooks and permissions, and the four skills are installed under
`.claude/skills/<name>/SKILL.md`. SessionStart and UserPromptSubmit carry
`--project 'KEY'`, and so does Stop (project-scoped installs only; the global one passes none), which uses it to tell
vault agents visible from the project apart from foreign ones when a delegation is scanned.

Legacy cleanup: a Skillvolution-managed block in `CLAUDE.md` is removed.

**Reminder behavior** (verified live): `SessionStart` prints its session-start text (the
lean form for Claude Code) as `hookSpecificOutput.additionalContext` JSON; plain stdout reaches the model only
as a "hook success" status line. `Stop` scans the session transcript JSONL from the stored offset;
work = `Edit`/`Write`/`MultiEdit`/`NotebookEdit`, a `Bash`/`PowerShell` call whose command writes
files (`sed -i`, a redirection, `rm`, `git apply`…), a successful `get_skill`, or a delegation to a managed vault agent visible from the current project (Claude Code `Agent`/`Task`; not `sv-*`; the generated file must carry the skillvolution marker), a review
counts only when `publish_skill`, `publish_agent` or `report_skill_outcome` succeeds. If the latest work is
newer than the latest successful review, the hook prints
`{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":...}}`
and Claude continues the same turn; `stop_hook_active` prevents repeat
blocking.

**Search reminder**: `UserPromptSubmit` runs `hook prompt`, which drains the payload on
stdin without reading it and prints
`{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":...}}`
with the same fixed reminder every time.

**`setup --remove`**: deletes the four skill files (and their directories once empty;
a file without its marker is skipped with a note), strips the three hook entries
and the `mcp__skillvolution` permission grant (`Agent` and `Task` stay, and setup notes them), removes the `.mcp.json`/user-scope MCP
entry (`claude mcp remove` globally), and keeps every user-owned key.

## OpenCode

**Global** (`$XDG_CONFIG_HOME/opencode`, default `~/.config/opencode`;
`opencode.jsonc` is used when it already exists and parses as JSON (trailing
commas allowed) — with comments it errors and asks you to merge manually;
both files existing is an error):

- `opencode.json` (or `.jsonc`):

```json
{
  "mcp": {"skillvolution": {"type": "local",
    "command": ["BIN", "--db", "DB", "serve", "--client", "opencode"], "enabled": true}},
  "permission": {
    "task": "allow",
    "skillvolution_search_skills": "allow",
    "skillvolution_get_skill": "allow",
    "skillvolution_report_skill_outcome": "allow",
    "skillvolution_publish_skill": "allow",
    "skillvolution_usage_report": "allow",
    "skillvolution_search_agents": "allow",
    "skillvolution_install_agent": "allow",
    "skillvolution_list_models": "allow",
    "skillvolution_publish_agent": "allow",
    "skillvolution_compare_candidate": "allow"
  }
}
```

- the four skills (`skills/<name>/SKILL.md`), `AGENTS.md` marker block, and
  `plugins/skillvolution.js` — the plugin that drives reminders (with `BIN` and `DB` baked in; the project key is `null`, so the global plugin sends none).

**Project** (`<dir>`): `opencode.json` at the root (`opencode.jsonc` in a
project is refused), `AGENTS.md` marker block,
`.opencode/skills/<name>/SKILL.md` (four), `.opencode/plugins/skillvolution.js`.
A legacy `instructions` entry pointing at the old skill path is dropped and
never recreated.

**OpenCode 1.x and 2.x**: the same `plugins/skillvolution.js` loads in both. 1.x runs its `server`
hooks (`experimental.chat.system.transform`, `chat.message`, `tool.execute.after`, `event`). 2.x runs
`setup`, which registers `session.hook("context")` (session-start note), `session.hook("prompt")` (search reminder),
`tool.hook("execute.after")` (work and delegations) and `event.subscribe` (turn ends). Behavior is the same.

**Reminder behavior** (plugin, not hooks): the plugin injects the session-start note
into the system prompt, tracks work (`edit`, `write`, `multiedit`, `patch`,
`apply_patch`, a `bash` call whose command writes files, a tool ending in `get_skill`, or a `task` (1.x) / `subagent` (2.x) delegation to a managed vault agent (not `sv-*`; the generated file must carry the skillvolution marker)) and review tools (any tool containing
`publish_skill`, `publish_agent` or `report_skill_outcome`) per top-level session — a subagent session's
file edits count toward the parent, but its own `get_skill` loads and reports do not (it reports
its skills itself) — and appends a reminder to the next turn after unreviewed
work. For each new user message, the `chat.message` hook (2.x: `session.hook("prompt")`) makes the plugin append the fixed search reminder (its own copy of the text `hook prompt` prints; the message text is never read or sent anywhere) to that
turn's system prompt; subagent sessions get none. The plugin never spawns its own prompt turn, doesn't cache a failed session-start load (it retries on the next turn), and strips an inherited `CLAUDE_PROJECT_DIR` from the child environment.
Every call names `--client opencode`, so the telemetry attributes it to OpenCode: each
top-level `task`/`subagent` delegation is recorded through `hook delegation` and each
reminder that fires through `hook reminder`, both fire and forget.

**`setup --remove`**: deletes the four skill files and the plugin (and emptied skill
directories; a skill file without its marker is skipped with a note), strips the `mcp`
entry, the ten `skillvolution_*` grants, `task` if setup set it, and the
AGENTS.md block.

## Devin CLI

**Global** (`~/.config/devin`, or `%APPDATA%\devin` on Windows;
`XDG_CONFIG_HOME` is not consulted):

- `mcp_config.json`:

```json
{"mcpServers": {"skillvolution": {"command": "BIN",
  "args": ["--db", "DB", "serve", "--client", "devin"]}}}
```

- `config.json` — permissions plus all six hooks:

```json
{
  "permissions": {"allow": ["run_subagent", "read_subagent",
                            "mcp__skillvolution__*"]},
  "hooks": {
    "SessionStart": ["... hook session-start --client devin ..."],
    "UserPromptSubmit": ["... hook prompt --client devin ..."],
    "PostToolUse":  ["... hook tool-use ...",
                     "matcher": "^(write|edit|apply_patch|notebook_edit|exec|mcp__skillvolution__.*)$"],
    "Stop":         ["... hook stop --client devin ..."],
    "SessionEnd":   ["... hook session-end ..."],
    "PermissionRequest": ["... hook approve ...",
                     "matcher": "^(run_subagent|read_subagent|mcp__skillvolution__.*)$"]
  }
}
```

- the four skills (`skills/<name>/SKILL.md`) and the `AGENTS.md` marker block.

**Project** (`<dir>`): `.devin/mcp_config.json`, `.devin/config.json`,
`.devin/skills/<name>/SKILL.md` (four), `AGENTS.md`.

**Reminder behavior** (flag-tracked): `PostToolUse` sets `worked` on
`write`/`edit`/`apply_patch`/`notebook_edit`, on `exec` when its command writes files, and on the vault's `get_skill`, and
`reviewed` on `publish_skill`/`publish_agent`/`report_skill_outcome`; `UserPromptSubmit` injects the fixed search reminder;
`Stop` prints `{"decision":"block","reason":"..."}` while `worked` is set
after `reviewed`; `SessionEnd` drops the session row. `PermissionRequest`
→ `hook approve` returns
`{"decision":"approve","reason":"Skillvolution-managed tool"}` for
`run_subagent`, `read_subagent`, and every `mcp__skillvolution__*` tool —
including `publish_skill` and `publish_agent`, so the evaluator dispatch and the publish both
run unattended.

**Unverified**: the Devin hook payload shapes (including `UserPromptSubmit`'s `additionalContext` output, taken from Devin's lifecycle-hooks
docs) are exercised by tests but have not been verified against a live Devin session.

## Codex CLI

**Global** (`$CODEX_HOME`, default `~/.codex`):

- `config.toml`:

```toml
[mcp_servers.skillvolution]
command = "BIN"
args = ["--db", "DB", "serve", "--client", "codex"]
```

- `hooks.json` — same `{hooks: [{hooks: [...], matcher?}]}` group shape as
  Devin, with `SessionStart`, `UserPromptSubmit` (`hook prompt --client codex`),
  `PostToolUse`
  (matcher `^(apply_patch|Bash|mcp__skillvolution__.*)$`), `Stop`, `SessionEnd`,
  and `PermissionRequest` (matcher `^mcp__skillvolution__.*$` →
  `hook approve`).
- the four skills (`skills/<name>/SKILL.md`), `AGENTS.md` marker block.

**Project** (`<dir>`): `.codex/config.toml` (with a comment noting Codex
only loads project config after you accept its trust prompt),
`.codex/hooks.json`, `.codex/skills/<name>/SKILL.md` (four), `AGENTS.md`.

Codex has **no per-tool permission grant** — auto-approval runs through the
`PermissionRequest` hook instead. Work tools: `apply_patch`, a `Bash` call whose command writes files, and `get_skill` (the
`PostToolUse` matcher covers every `mcp__skillvolution__*` tool). `prompt`, `tool-use`,
and `stop` pass `--client codex`; `UserPromptSubmit` ignores the prompt; its fixed reminder, as `additionalContext`, is added
to the model's context.

**Unverified**: hook events and payload shapes not verified against a live
Codex session; MCP tool naming inside Codex (`mcp__skillvolution__*`) is
assumed from the matcher convention.

## Gemini CLI

**Global** (`$GEMINI_CLI_HOME/.gemini`, default `~/.gemini` — note
`GEMINI_CLI_HOME` substitutes for the home directory, not for `.gemini`
itself):

- `settings.json`:

```json
{
  "mcpServers": {"skillvolution": {"command": "BIN",
    "args": ["--db", "DB", "serve", "--client", "gemini"], "trust": true}},
  "hooks": {
    "SessionStart": ["... hook session-start --client gemini ..."],
    "BeforeAgent":  ["... hook prompt --client gemini ..."],
    "AfterTool":    ["... hook tool-use --client gemini ...",
                     "matcher": "^(write_file|replace|run_shell_command|mcp_skillvolution_.*)$"],
    "AfterAgent":   ["... hook stop --client gemini ..."],
    "SessionEnd":   ["... hook session-end ..."]
  }
}
```

`"trust": true` is set on the Skillvolution server only, and only when the
entry has no `trust` key — a `trust: false` you set survives reruns.

- the four skills (`skills/<name>/SKILL.md`, inside the `.gemini` dir) and the
  `GEMINI.md` marker block.

**Project** (`<dir>`): `.gemini/settings.json`, `.gemini/skills/<name>/SKILL.md`
(four), `GEMINI.md` at the root.

**Reminder behavior**: flag-tracked like Devin. Work tools:
`write_file`, `replace`, a `run_shell_command` call whose command writes files, and `get_skill` (the `AfterTool` matcher covers
`mcp_skillvolution_.*`); `AfterAgent` is the stop event. `BeforeAgent` runs `hook prompt`
(the payload is ignored); its `additionalContext` is appended to the prompt for that turn only.

**Unverified**: hook events (`BeforeAgent`/`AfterTool`/`AfterAgent`) and the
`mcp_skillvolution_*` tool naming not verified against a live Gemini
session.

## Cursor

**Global** (`~/.cursor`): the four skills (`skills/<name>/SKILL.md`), `mcp.json`
(`mcpServers` entry, `"type": "stdio"`), `hooks.json`, and
`cli-config.json` permissions:

```json
{"permissions": {"allow": ["Mcp(skillvolution:*)"]}}
```

**Project** (`<dir>`): `.cursor/skills/<name>/SKILL.md` (four),
`.cursor/mcp.json`, `.cursor/hooks.json`, `.cursor/cli.json` (same
permission grant), and `.cursor/rules/skillvolution.mdc` — a rule file with
`alwaysApply: true` carrying the trigger instruction. There is no global
rules file, so globally the skills plus the full SessionStart catalog are the only
trigger. The rule mentions `skill-acquisition`, `skill-evaluation` and
`agent-evaluation` too.

`hooks.json` uses Cursor's flat shape (no group wrapper), with `"version": 1`
added only when the file doesn't already carry it:

```json
{"hooks": {
  "sessionStart": [{"command": "'BIN' --db 'DB' hook session-start --client cursor",
                    "timeout": 10}],
  "postToolUse":  [{"command": "... hook tool-use --client cursor", "timeout": 10,
                    "matcher": "^(Write|Shell|MCP:skillvolution_.*)$"}],
  "stop":         [{"command": "... hook stop --client cursor", "timeout": 10}],
  "sessionEnd":   [{"command": "... hook session-end", "timeout": 10}]}}
```

**Reminder behavior**: flag-tracked like Devin. Work tools: `Write`, a `Shell` call whose command writes files, and `get_skill`
(the `postToolUse` matcher covers `MCP:skillvolution_.*`).

**No prompt hook**: unlike the other clients, Cursor gets no per-prompt reminder.
Its `beforeSubmitPrompt` hook can only allow the prompt or block it
(`continue`/`user_message`) and has no field to add context for the model, so there is
nothing for `hook prompt` to return (`hook prompt --client cursor` is rejected).
Retrieval relies on the full SessionStart catalog, the skills, and the rule file.

**Unverified**: hook events and the `postToolUse` matcher not verified
against a live Cursor session; the `MCP:skillvolution_*` tool naming and the
`Mcp(skillvolution:*)` permission string follow Cursor's documented
conventions.

## Subagent files (`agents`)

`skillvolution agents add`, or the `install_agent` MCP tool, writes subagent files for clients
`setup` configured, Claude Code and OpenCode only; `setup` itself does not write them (see
[cli.md](cli.md#agents), [architecture.md](architecture.md#agents)). The MCP server learns which
client it serves from the `--client` that setup writes into every MCP entry (`doctor --fix` or a
rerun of setup adds it to an install from before v0.7.0); `search_agents`, `install_agent`,
`list_models` and `publish_agent` are in the permission grants shown above for OpenCode, and
Claude Code's `mcp__skillvolution` grant covers them. At session start Claude Code and OpenCode
also get a note to check `search_agents` before delegating, and the agent upkeep notices (no
agent list), none of it for a subagent session; managed agent files that are behind
the vault are refreshed (an update that changes the tier, adds skills or widens the tools waits
for `agents sync`) and heavily used agents are promoted to a per-user install (see
[architecture.md](architecture.md#agents)). OpenCode 1.x does not hot-reload agent files, so the
session-start note asks for a restart after a refresh.

v0.8.0 removed the built-in `sv-high`, `sv-mid` and `sv-low` agents: a tier is only the
field of a vault agent that picks its model. `agents sync` (the dry run reports them,
`--apply` removes them) and the session start delete the managed copies older versions
left in `.claude/agents/` and `.opencode/agents/`; a copy edited by hand is left in place,
and `doctor` warns about it.

- **Claude Code**: `.claude/agents/<id>.md` (global `$CLAUDE_CONFIG_DIR/agents`). Frontmatter `name`,
  `description`, `model` (`opus|sonnet|haiku` by tier), `effort`, and `disallowedTools` derived
  from the denied abstract tools (`shell` denies `Bash, PowerShell, Monitor`). Every generated
  file also denies `Agent, Task`, so no Skillvolution agent can delegate to another subagent
  (such as `general-purpose`). Cursor also reads this directory and may not accept the model
  aliases.
- **OpenCode**: `.opencode/agents/<id>.md` (global `~/.config/opencode/agents`). `mode: subagent`,
  `model` only if configured with `agents models add opencode ...` (or `set`), and `permission` entries
  set to `allow` or `deny` for edit, bash, webfetch and websearch, and always `task: deny`, so no
  Skillvolution agent can delegate to another subagent. OpenCode can deny MCP tools
  only per server with a wildcard (`<server>_*`); skillvolution does not write those because it
  does not know your servers, so a denied `mcp` is not enforced (it warns). Effort is not written
  because markdown agents do not document it.
- The body ends with the agent's vault skills as `id vN`, the published version visible from the
  agent's scope when the file was generated; the subagent is told to pass that version to
  `get_skill`. Skills are therefore pinned until `agents sync --apply` (a new skill version
  is flagged there as `! skill ID vA -> vB`).
- Every file starts (after the frontmatter) with the `skillvolution-managed:agent:` marker.
  `setup --remove` leaves these files and lists them; remove them with `agents remove <id>`.
- A file written inside a project (`agents add`, `install_agent`, a sync or a refresh) gets an
  anchored line in the repository's `.git/info/exclude` (the shared git directory in a worktree),
  inside a `# skillvolution:start` / `# skillvolution:end` block, so it is never committed by
  accident; `.gitignore` is not touched and the line goes away when the file is removed.
  Per-user files never touch an exclude file.
- After delegating to such an agent, the `evolution` skill has the orchestrator report its
  id and version from the marker (not for `sv-*`). The OpenCode plugin counts a `task` (1.x) or `subagent` (2.x) call whose
  `subagent_type` (1.x) / `agent` (2.x) has a marked file in the project's `.opencode/agents/` (found under the plugin input's `worktree`, i.e. the repository root, else `directory`) or the per-user
  `~/.config/opencode/agents/` (`XDG_CONFIG_HOME`) as work, like a `get_skill` load. Both the Claude Code hook and the plugin then end the reminder with a
  line `Delegated vault agents to report: <id> v<N>, ...` naming the delegated agents (version from the marker).

## What `setup --remove` keeps

`--remove` deletes only entries Skillvolution owns (recognized by ownership
markers or command text) and never touches keys it didn't write — your other
`mcpServers`, hook entries, permissions, `hooks.json` `version`, and files
without our marker all survive. Managed files that exist solely because of
setup (the four skill files, plugin, rule file) are deleted, each only when it carries
its own marker (`skillvolution-managed:<name>:`) — a user's own file at one of those
paths is skipped with a `skipped … (not ours)` note, and the same file makes `setup`
itself refuse with an `unowned … skill conflict`. A `skills/<name>` directory left
empty is removed; one that still holds your files stays. Empty marker blocks (`skillvolution:start`
/`end`) are stripped from `AGENTS.md`/`GEMINI.md`, leaving your own content.

## Environment variables

| Variable | Effect |
|---|---|
| `SKILLVOLUTION_DB` | Default vault path when `--db` is omitted |
| `SKILLVOLUTION_NO_INPUT` | Non-empty → non-interactive setup: every detected client configured |
| `SKILLVOLUTION_NO_SETUP` | Installer: skip `setup` after install |
| `SKILLVOLUTION_VERSION` | Installer: version to download |
| `SKILLVOLUTION_INSTALL_DIR` | Installer: binary destination |
| `SKILLVOLUTION_NO_MODIFY_PATH` | Installer: don't touch `PATH` |
| `SKILLVOLUTION_CLAUDE_TIMEOUT_SECS` | Timeout for `claude mcp` calls (default 30) |
| `CLAUDE_CONFIG_DIR` | Claude global config dir (default `~/.claude`) |
| `XDG_CONFIG_HOME` | OpenCode global config root (absolute paths only) |
| `XDG_DATA_HOME` | Vault location root (absolute paths only) |
| `CODEX_HOME` | Codex global config dir (default `~/.codex`) |
| `GEMINI_CLI_HOME` | Substitutes for home when locating `~/.gemini` |
| `APPDATA` | Devin config dir base on Windows |
| `LOCALAPPDATA` | Vault location on Windows |
| `CLAUDE_PROJECT_DIR` | Fallback project-key source for hooks |
| `HOME`, `USERPROFILE`, `PATH` | Home/config resolution and client detection |

## Known unverified points

- Devin, Codex, Gemini and Cursor hook wiring is generated and
  unit-tested but has not been verified against live sessions of those
  clients. Claude Code's hook flow is verified live (last tested: 2.1.346, end to end from an empty
  vault).
- Cursor: the `postToolUse` event name, its `matcher` support, and the
  `MCP:` tool-name prefix follow Cursor docs but are unverified live.
- Codex/Gemini/Cursor MCP tool naming (`mcp__skillvolution__*`,
  `mcp_skillvolution_*`, `MCP:skillvolution_*`) is assumed from each
  client's conventions.
- Codex has no static per-tool grant — approval relies on the
  `PermissionRequest` hook.
- Gemini `trust: true` is scoped to the Skillvolution server entry and is
  not re-asserted once you set `trust` yourself.
- `hook approve` auto-approves `publish_skill` and `publish_agent` for Devin (and any
  `mcp__skillvolution__*` tool under Codex's `PermissionRequest`) — this is
  what lets the review flow run without prompts.
