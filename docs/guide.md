# User guide

How to install, configure, curate, and maintain Skillvolution. The
[README](../README.md) has the overview and quick start; [cli.md](cli.md) is the
flag-by-flag reference.

## Install

[`install.sh`](../install.sh) / [`install.ps1`](../install.ps1) run the release's cargo-dist
installer. It verifies each archive's SHA-256, puts the binary in `~/.local/bin`, and adds
that directory to `PATH`. Then the script runs `skillvolution setup`. After that,
`skillvolution update` installs newer releases ([Upgrading](#upgrading)); rerunning the
install command also works, and setup is idempotent.

| Variable | Effect |
|---|---|
| `SKILLVOLUTION_VERSION=0.7.1` | Pin a release (`0.7.1` or `v0.7.1`); default is the latest |
| `SKILLVOLUTION_NO_SETUP=1` | Install only; skip `skillvolution setup` |
| `SKILLVOLUTION_NO_INPUT=1` | No questions: configure every detected client and keep the default database path |
| `SKILLVOLUTION_SYSTEM1=0` or `1` | Skip [System 1](#system-1) or install it without asking; unset, setup asks |
| `SKILLVOLUTION_INSTALL_DIR=DIR` | Install somewhere other than `~/.local/bin` |
| `SKILLVOLUTION_NO_MODIFY_PATH=1` | Don't touch `PATH` (`install.sh` only) |

If you want the binary without configuring anything, run the release installer directly:
`https://github.com/KikeKnox/Skillvolution/releases/latest/download/skillvolution-installer.sh`
(`.ps1` on Windows).

**Build from source** (requires Rust 1.88 or newer):

```bash
cargo install --locked --path .
```

Prebuilt binaries cover Linux x86_64/aarch64 (gnu and musl), macOS x86_64/aarch64, and
Windows x86_64 (MSVC). A release is published only after CI passes.

## Setup

```bash
skillvolution setup                          # global: configure detected clients for your user
skillvolution setup --client claude-code,codex
skillvolution setup --client all             # every client, detected or not
skillvolution setup --project DIR [--project-key KEY] [--client ...]
skillvolution setup --dry-run                # unified diff of every file, nothing written
skillvolution setup --remove                 # undo (see Uninstall)
```

`setup` writes the four skills, the MCP server entry, the hooks or plugin each client
uses, and the permission grants the review flow needs to run unattended. Rerun it after
you install a new AI client and after every binary upgrade.

Setup detects a client by its CLI on `PATH` (`claude`, `opencode`, `devin`, `codex`,
`gemini`, `cursor-agent`/`cursor`) or by an existing config directory. Exact file
locations: [docs/configuration.md](configuration.md). Hook and plugin behavior:
[docs/integrations.md](integrations.md).

<details>
<summary><b>What global <code>setup</code> writes, per client</b></summary>

Every client gets the four managed skills (`evolution`, `skill-evaluation`,
`skill-acquisition`, `agent-evaluation`) at `skills/<name>/SKILL.md`, plus the following:

| Client | Files and entries | Review reminder | Notes |
|---|---|---|---|
| Claude Code | `SessionStart`/`UserPromptSubmit`/`Stop` hooks and `permissions.allow` (`Agent`, `Task`, `mcp__skillvolution`) in `settings.json`; MCP registered via `claude mcp add-json --scope user` (skipped when an identical registration already exists) | `hook stop` scans the session transcript for file edits (`Edit`, `Write`, `MultiEdit`, `NotebookEdit`, or a `Bash`/`PowerShell` command that writes files, such as `sed -i` or a redirection), `get_skill` loads, or a delegation to a managed vault agent (Claude Code `Agent`/`Task`, OpenCode `task` (1.x) / `subagent` (2.x); not `sv-*`; the generated file must carry the skillvolution marker) after the last successful review call. It returns `additionalContext` JSON, which makes Claude continue the turn | Blocking verified live (Claude Code 2.1.283). The prompt hook adds a fixed search reminder as `additionalContext`. If `claude` isn't on `PATH`, setup prints the `mcp add-json` command for you to run |
| OpenCode | `mcp.skillvolution` entry and `permission` allows (`task`, each `skillvolution_*` tool) in `opencode.json`/`opencode.jsonc`, `AGENTS.md` marker block, `plugins/skillvolution.js` | The plugin injects a short session-start note and a fixed search reminder into the system prompt. When a turn that edited files, loaded a skill, or delegated to a managed vault agent goes idle without a review, it adds a reminder to later turns' system prompts | Never blocks a turn and spends no extra model turn. The reminder is added from the `chat.message` hook (1.x) or `session.hook("prompt")` (2.x) |
| Devin CLI | `mcp_config.json` server entry, `config.json` (`permissions.allow`: `run_subagent`, `read_subagent`, `mcp__skillvolution__*`, plus `SessionStart`/`UserPromptSubmit`/`PostToolUse`/`Stop`/`SessionEnd`/`PermissionRequest` hooks), `AGENTS.md` marker block | `hook tool-use`/`hook stop --client devin` keep per-session worked/reviewed flags. A stop after unreviewed work prints `{"decision":"block"}` | The `UserPromptSubmit` reminder follows Devin's docs but are not verified live. `hook approve` auto-approves `run_subagent`/`read_subagent` and every `mcp__skillvolution__*` tool, including `publish_skill` (see [Safety and limitations](#safety-and-limitations)) |
| Codex CLI | `[mcp_servers.skillvolution]` in `config.toml`, `hooks.json` (SessionStart, UserPromptSubmit, PostToolUse on `apply_patch` and `mcp__skillvolution__*`, Stop, SessionEnd, PermissionRequest on `mcp__skillvolution__*`), `AGENTS.md` | Same flag tracking as Devin; `{"decision":"block"}` on Stop | `UserPromptSubmit` adds the search reminder. A project-mode `.codex/config.toml` loads only after you trust the project in Codex. Your `approval_policy` decides whether tools run without prompting |
| Gemini CLI | `mcpServers.skillvolution` (with `trust: true` unless already set) and `SessionStart`/`BeforeAgent`/`AfterTool`/`AfterAgent`/`SessionEnd` hooks in `settings.json`, `GEMINI.md` marker block | Same flag tracking. AfterAgent, Gemini's Stop, prints `{"decision":"deny"}` | `BeforeAgent` appends the search reminder to that turn's prompt. MCP tools are named `mcp_skillvolution_*`. `trust` is the documented way to skip tool-confirmation prompts for one server |
| Cursor | `mcpServers.skillvolution` in `mcp.json`, `hooks.json` (sessionStart, postToolUse on `Write` and `MCP:skillvolution_.*`, stop, sessionEnd), `permissions.allow` `Mcp(skillvolution:*)` in `cli-config.json` | Same flag tracking; `stop` prints `{"followup_message": ...}` | Cursor has no global rules file, so globally the skills and the full SessionStart catalog are the only trigger. Project setups also write `.cursor/rules/skillvolution.mdc`. No per-prompt reminder: Cursor's `beforeSubmitPrompt` can only allow or block a prompt |

</details>

<details>
<summary><b>Global vs. project setup, and how files are written</b></summary>

**Global (default)** configures the current user once, and every project shares it.
Without `--client`, setup detects the installed clients and asks which to configure when
a terminal is attached:

- `y`, `yes`, a blank line, or EOF means yes; `n` or `no` means no.
- Any other answer gets the question once more, then counts as yes.

With no terminal, or with `SKILLVOLUTION_NO_INPUT` set, every detected client is
configured. If no client is detected, nothing is configured, but the vault is still
provisioned.

After the client questions, a terminal also gets `Vault database path [<default>]:`
unless `--db` or `SKILLVOLUTION_DB` already picked a path. A blank line accepts the
default, and a leading `~/` expands to your home directory.

At the very end, when [System 1](#system-1) is not installed, setup offers to install
it (`Install System 1, the local semantic search for the vault? ... [Y/n]`, same answer
rules), also when no client was detected. `SKILLVOLUTION_SYSTEM1=0` skips it and `=1`
installs it without asking; with no terminal, or with `SKILLVOLUTION_NO_INPUT` set, it is
installed. A failed install (offline, no release asset) only prints a warning and never
fails setup; an installed System 1, enabled or not, is left as it is.

`--client` (comma-separated) skips the questions. `both` means `claude-code` +
`opencode`, kept for backwards compatibility. `--bin` records a binary path other than
the running executable.

**Project** (`--project DIR`) writes the same pieces into the project's own files:
`.claude/`, `.opencode/`, `.devin/`, `.codex/`, `.gemini/`, and `.cursor/`, plus the
root-level `AGENTS.md`, `GEMINI.md`, `opencode.json`, and `.mcp.json`.

- It bakes `--project <key>` into the MCP server entry and the OpenCode plugin. `<key>`
  defaults to the sanitized name of `DIR`; override it with `--project-key`. `serve`'s
  runtime detection uses the enclosing git repository's root name instead, so the two
  differ when `DIR` is a subdirectory of a larger repo.
- It refuses a project-level `opencode.jsonc`. Merge it into a strict `opencode.json`
  first.
- `--client` defaults to `all` in this mode.

**How files are written**

- **Validated first.** Every planned change is validated before anything is written.
  Writes are atomic (temp file + rename) and roll back if a later write fails.
- **Backups.** A changed file's previous content is kept as `.skillvolution.bak`,
  `.bak.1`, and `.bak.2`. Fully managed files (the skills, the plugin, the Cursor rule)
  get no backups, and byte-identical writes are skipped.
- **MCP entries.** Global setup merges into an existing MCP entry and keeps your keys
  (`env`, `enabled: false`, timeouts). Project setup replaces the `skillvolution` MCP
  entry whole, discarding any pre-seeded `env`/`cwd`/`url` from a possibly untrusted
  repo. Permission grants only fill in keys you haven't set yourself.
- **Hooks.** Setup recognizes its own hook commands by their content, so a rerun
  replaces them in their existing slot instead of duplicating them or reordering other
  tools' hooks. Stale entries that an older version wrote under events it no longer uses
  are removed.
- **Claude Code registration.** An identical user-scope registration is left alone:
  setup prints `skillvolution is already registered with Claude Code; unchanged.`
- **Refusals.** `setup` refuses to write through a symlinked config file. It also
  refuses a `SKILL.md`, plugin, or `.mdc` rule file that doesn't carry its managed
  marker.
- **Legacy installs.** Version 0.1.x supported only project-level installs. If the
  current repo still has one next to the global install, hooks run twice there. Global
  `setup` warns about Claude Code's leftover entries (`.claude/settings.local.json`,
  `.mcp.json`), and `doctor` reports a `legacy install` warning.

</details>

## Subagents

The vault can also hold subagent definitions (`AGENT.md`, tiered `high|mid|low`). Skillvolution
turns them into subagent files for Claude Code and OpenCode, either from the CLI
(`skillvolution agents add`) or from a session through the MCP tools.

- **Tiers and models.** Every vault agent has a tier (`high`, `mid` or `low`), and the tier is
  its minimum model level: the file gets the tier's best enabled model, and a single
  delegation can pass a higher tier's model when the task justifies the cost. The tier records
  the cheapest level that does the job well, so one hard task does not raise it. Claude Code
  takes a model per call; on a client that can't, reinstall the agent with a pinned model
  (`install_agent`'s `model`) instead. Each client and tier has a ranked list of models
  (`agents models add|remove|enable|disable`, or `set`/`unset` for a single one); the best
  enabled one goes in the file.
- **From the agent, too.** `search_agents`, `install_agent`, `list_models`, and
  `publish_agent` let a session find, install, and publish agents itself (see [MCP tools](cli.md#mcp-tools)). `install_agent` can pin a model, and `agents sync` keeps that pin.
- **Out of git.** Files written inside a project get an anchored line in
  `.git/info/exclude` (the common git directory in a worktree), whether `install_agent` or
  `agents add|sync` wrote them; `agents remove` takes the line back out.
- **At session start** (Claude Code and OpenCode, top-level sessions only):
  - managed files behind the vault are refreshed, except hand-edited ones and updates that
    widen tools, add skills, or change the tier, which session start reports as needing
    review and which wait for `agents sync --apply`;
  - once a day, an agent used in most of your projects is promoted to a per-user install,
    and its unedited project copies are retired. `agents promotion` shows and sets the
    thresholds (default: 75% of active projects, more than 5 projects, 3
    delegations each; no time window: every event the vault keeps counts).
- **Your edits are safe.** `agents sync` is a dry run until `--apply`. Hand-edited files are
  never overwritten without `--force`, and then only after a backup.
- **Pinned skills.** Listed skills are pinned to the version seen when the file was
  generated; `agents sync` flags newer ones.
- **No nesting.** A Skillvolution agent can never delegate to other subagents.

See [docs/cli.md#agents](cli.md#agents) and
[docs/architecture.md#agents](architecture.md#agents).

## Publishing a skill manually

Agents publish after an evaluation. The evaluator, a fresh subagent, first calls
`compare_candidate` to see which vault entries resemble the candidate, then asks of each
whether following it would have prevented the problem the lesson solves: a duplicate is
discarded, an improvement replaces that skill as its next version, and anything else is judged
alone. Similarity is the mean of the cosine of description and tags and of the start of the
body, with a threshold of 0.859, measured on 94 real skills rewritten in English and Spanish
(94 of 94 origins found on the half that did not choose the threshold; on average 1.3 of
the 93 other skills also pass). Known limit: the rewrites were written by a model that had read
the original, so an independent rediscovery may score lower. Without System 1 the comparison
is lexical. With System 1 answering, `publish_skill` and `publish_agent` refuse a new id whose best
match in the vault is not listed in `compared_with`; with System 1 off or failing, nothing
is refused for that reason. When you publish a skill yourself, you act as the evaluator. Write a `SKILL.md`:

```markdown
---
name: my-skill-id
description: Use when <situation or symptom an agent would search for>
tags: [tool, topic]
scope: global
---
## When to use
...
## Procedure
1. ...
## Pitfalls
- ...
## Verification
...
```

**Rules**

- `name` (the id): lowercase letters and digits separated by single hyphens, at most 64 bytes.
- `description`: one line that starts with "Use when", at most 280 bytes.
- `tags`: up to 8, lowercase-hyphenated, at most 32 bytes each. Write them as `[a, b]` or comma-separated.
- `scope`: optional, `global` (the default) or `project`. `--scope` overrides it. A
  skill's scope is fixed when it is first published.
- The body has the four `##` sections in this order: When to use, Procedure, Pitfalls,
  Verification.
- Credential-shaped values are scanned for and refused.
- The frontmatter takes simple `key: value` lines only. Multi-line YAML values are
  rejected, other keys are ignored, and an inline `# comment` is not stripped: it
  becomes part of the value.

`publish` checks the whole file before it writes anything. It reports every problem it
finds at once, together with the template.

```bash
skillvolution publish ./SKILL.md                      # new global skill
skillvolution publish ./my-skill --scope project      # PATH may be a directory holding SKILL.md
skillvolution publish ~/.claude/skills                # bulk: every */SKILL.md and */AGENT.md one level down
skillvolution get my-skill-id > SKILL.md              # fetch an existing skill, edit it...
skillvolution publish ./SKILL.md --replace            # ...and publish the next version
```

- **Existing ids.** `publish` refuses an id that already exists unless you pass
  `--replace`, which publishes the next version. `--replace` also acknowledges replacing a
  proven version (one with more helped than failed reports). The replaced version keeps
  half its record in ranking.
- **Bulk import.** `publish DIR` on a directory with no `SKILL.md` of its own publishes
  every `DIR/*/SKILL.md` and `DIR/*/AGENT.md` independently
  ([agent files](cli.md#publishing-an-agentmd)). A file without a `name` takes its directory's
  name, and existing ids are skipped unless you pass `--replace`. It prints one
  `[published]`/`[skipped]`/`[rejected]` line per file and ends with a summary. The exit
  code is 1 if any file was rejected. `--id` isn't allowed in bulk mode.
- **Other flags.** `--id` overrides `name`. `--project KEY` names the project for
  `--scope project`; without it the enclosing git repository is used. `--evidence TEXT`
  replaces the default evidence note.

Agents are told not to use `skillvolution publish` on their own initiative, because it
skips the fresh evaluator. They use it only when you ask them to publish a file you wrote
or approved.

## Curation

Publication is automatic, so humans review afterwards. These are the questions to ask:

- **What's failing?** Run `skillvolution outcomes --failing`, then
  `skillvolution outcomes ID` for the log. Failed reports name the step that was wrong.
- **What gets loaded but never reported?** Run `skillvolution outcomes --unreported`.
  `loaded` counts the (project, UTC day) pairs in which `get_skill` returned the current
  version. `unreported` counts the pairs with no outcome report from that project on that
  day.
- **Is this skill trustworthy?** `skillvolution show ID` shows the evidence and the
  evaluator's verdict note. `skillvolution deprecate ID` hides the skill;
  `skillvolution purge ID` removes it for good, with its outcomes, loads and usage telemetry
  (`telemetry history ID` forgets it). `purge` uses secure-delete, `VACUUM`, and
  a WAL checkpoint, and warns when it can't compact because another connection holds the
  vault open.
- **Fix it by hand:** `get` the skill, edit the file, then `publish --replace`.

`import` merges instead of replacing. Identical revisions are skipped, a conflicting
revision aborts the whole import, and a skill that exists under a different scope is
refused. `export` leaves out per-session hook state, load and usage telemetry, client
versions, and models.

## Doctor

`skillvolution doctor` makes no changes unless you pass `--fix`. It checks:

- the database: presence, schema version, `PRAGMA quick_check`, search-index
  completeness, and row counts;
- every detected client: whether it is configured and up to date, whether each managed
  skill is current, whether the configured binary path still exists, whether Claude
  Code's MCP registration is in place (or, with the `claude` CLI off `PATH`, that it cannot
  be checked), and whether each MCP entry passes `--client`;
- each client's CLI version: whether it moved to another version range since setup, is
  newer than the last tested version, or cannot be read;
- leftover project-level installs;
- managed agent files (warn-only, nothing when there are none): edited by hand, outdated,
  missing from the vault (or deprecated, or a skill rather than an agent), the same id at
  project and user level, no model for a tier, and unavailable `skills:`. `--fix` doesn't
  regenerate them: run `skillvolution agents sync --apply`;
- agents that pass the promotion thresholds, which `--fix` installs per user.

It exits 0 when nothing fails; warnings don't count as failures.

`doctor --fix` prints a `[fixed]` line for each repair, then runs every check again. The
exit code reflects that final report.

| `--fix` repairs | `--fix` never touches |
|---|---|
| An older vault schema: migrated, as any first open would do | Clients that are only installed or not installed. Configuring one is your call |
| A search index with missing or orphaned rows: rebuilt in one transaction | A newer-schema or non-Skillvolution database |
| A configured client whose files differ from what `setup` would write (stale skill, missing binary): global setup re-applied for exactly that client, with the same validation, backups, and symlink refusal | A failing `PRAGMA quick_check`: it prints `[not fixable]` guidance instead (restore a `skillvolution backup`, or `export` and `import` into a fresh vault) |
| A missing Claude Code MCP registration: re-registered | |
| An MCP entry without `--client`, or a changed client version: setup re-applied, version recorded | |
| Candidate agents for a per-user install: promoted | |

## Where the vault lives

One database is shared by every client and project.

| Platform | Default path |
|---|---|
| Linux / macOS | `~/.skillvolution/skills.db` (`$USERPROFILE` when `HOME` is unset) |
| Windows | `%USERPROFILE%\.skillvolution\skills.db` |

A vault from an earlier release stays where it is: when `~/.skillvolution/skills.db` doesn't
exist and a vault is found at the old default (`$XDG_DATA_HOME/skillvolution/skills.db`, else
`~/.local/share/skillvolution/skills.db`; on Windows `%LOCALAPPDATA%\skillvolution\skills.db`),
the first command records its path once as `vault` in `~/.skillvolution/config.toml` and keeps
using it. `relocate` and global `setup` keep `vault` in step with the vault they use, so
commands run without `--db` follow it. Precedence: [configuration.md](configuration.md#vault-database-path).

- **Overrides.** `--db PATH` overrides the path for one invocation, and
  `SKILLVOLUTION_DB` overrides it everywhere. `XDG_DATA_HOME` (only for finding an old vault)
  is honored only when set to an absolute path. The path is embedded in every client config `setup` writes.
- **Keep it on a local disk.** SQLite WAL mode is unsafe on network filesystems under
  concurrent access. On Linux, `setup` and `relocate` warn when the target is on `nfs`,
  `cifs`, `sshfs`, or a similar filesystem. The check is advisory, and it doesn't run on
  macOS or Windows.
- **Moving it.** `skillvolution relocate NEW-PATH` copies the database with `VACUUM INTO`
  and verifies the copy against the source. It then repoints every global client config
  that referenced the old path (re-registering Claude Code's MCP server) and renames the
  old file to `PATH.relocated.bak`. Project-level installs are left alone; rerun
  `setup --project DIR` for those.

### Several machines

The vault's strength is that what one machine learns can reach all the others. To
coordinate them, share the **export**, never the database file:

```bash
# on the machine that learned something
skillvolution export -o ~/vault-sync/skills.json   # a git repo or a synced folder
# on each of the other machines
skillvolution import ~/vault-sync/skills.json
```

- **Use a git repository or a synced folder** (Syncthing, Dropbox, a network share) for the
  JSON file. Git also gives you history and review of what each machine added.
- **Don't put `skills.db` itself there.** SQLite in WAL mode needs local file locking and
  shared memory. A synced or network copy of a live database, with its `-wal` file, can
  corrupt or diverge when two machines write to it.
- **Import is a merge.** Identical revisions and outcomes are skipped, new ones are added,
  and deprecations carry over (an `undeprecate` doesn't, so repeat it on each machine). It runs in one transaction, so it either applies fully or
  not at all.
- **Conflicts stop the import.** If two machines each published a *different* version
  with the same number of the same skill (both made v3 of `foo`), or the same id with a
  different scope, `import` aborts and names the skill. Resolve it on one machine
  (`show`, `get`, then `publish --replace` or `purge --version`), export again, and
  import. Importing often, before publishing on another machine, keeps this rare.
- **Project scope follows the repository name.** The project key is the name of the
  repository's root directory, so clone your repositories under the same name on every
  machine, or their project skills won't be visible there.
- **Not exported:** loads, telemetry events, client versions, models and hook state stay
  on each machine.

## Retrieval and ranking

**The per-prompt hook** (`hook prompt`) is a fixed reminder: on every prompt it prints the
same sentence telling the agent to call `search_skills` (query in English) for any
non-trivial task and `get_skill` a clear match, and `search_agents` before delegating. It
never reads the prompt: nothing from it is scored, searched, recorded or stored. Measured
on 48 tasks, the fixed reminder made the agent search on 47 of them and load the right
skill on 28 of 32, where a hook that matched the prompt itself searched on 17 and loaded
the right skill on 26: when the hook suggested wrong skills, the agent stopped searching.
Older versions recorded a `suggest` event per matched prompt; those rows stay readable in
`telemetry`, and none is written any more.

**Lexical relevance gate.** When System 1 is enabled but cannot answer, the lexical
fallback of `search_skills` and `compare_candidate` keeps only hits that clear a gate, so a
keyword search never returns weak matches. It works on the query text as follows:

1. **Keywords.** Split on non-alphanumerics, accents folded, repeats dropped; at most 16
   are kept. Tokens under 3 characters are dropped, except 2-letter tech terms the vault
   contains (`ci`, `go`, `js`, `db`), which match whole words only. There are no word
   lists: it reads frequency statistics from your vault's own search vocabulary. A
   word present in 60% or more of your skills is filler (every description starts "Use
   when") and is dropped. A word in 25% or more still goes to the search but never counts
   toward the gate. A query where fewer than 70% of the words are found anywhere in the
   vault is taken to be in another language and returns nothing. These fractions apply
   from 10 skills up. In a vault of 3 to 9 skills only the words every skill contains are
   dropped; below 3 nothing is.
2. Fewer than 2 keywords: nothing is searched.
3. Search the vault, project-scoped and ranked as below, reading hits until one scores
   under half the top hit's score; the hits above that line are the candidates.
4. Gate: at least 2 distinct keywords must match the skill's id, tags, or description, in
   2 different places. A whole id or a compound tag like `docker-compose` is one place.
   Generic words (above) never count, and a match in the body alone isn't enough. Skip
   skills whose current version has 2 or more net failures (failed minus helped) or 2 or
   more net `not_applicable` reports (not applicable minus helped).

There is no translation: agents write queries in English, as the tools ask.

**Search ranking** (`search_skills`, `skillvolution search`):

- FTS5 `bm25` over id (weight 4), description (3), tags (2), and content (1), with the
  porter stemmer, so `restarts` finds `restarting`. Each query word is a prefix term;
  words under 3 characters match whole words only, so `go` never matches `google`.
- The text score is scaled by the skill's track record. The previous version's record
  counts at half weight, so a republished skill keeps part of what it earned:

  ```text
  net        = (helped - failed) + 0.5 * (prior_helped - prior_failed)
  multiplier = 1 + net / (|net| + 2)        # always in (0, 2); not_applicable doesn't count
  ```

- The full session catalog (Cursor only) is the top 30 visible skills by `net`, then id.

Agents are told to write every query in English, even when the user writes in another
language: 2–5 keywords (technology + action + symptom, plus the distinctive words of an
error), or with System 1 a description of what they are about to do.
Details: [docs/architecture.md#search-ranking](architecture.md#search-ranking) and
[#prompt-hook](architecture.md#prompt-hook).

## System 1

By default `search_skills` and `search_agents` rank by keywords (lexical). System 1 is an
optional local embedding model that ranks by meaning instead, so a plain-language
description of your work finds the right skill or agent without sharing its words. It is
off until you install it: `skillvolution setup` offers it (see [Setup](#setup)), and the
command below adds it later.

```bash
skillvolution system1 install   # download the daemon and the model, and turn it on
skillvolution system1 status    # installed, enabled, daemon running, model verified
skillvolution system1 disable   # back to lexical search; keeps the files
skillvolution system1 enable
skillvolution system1 remove    # stop the daemon, delete the files, turn it off
```

- **What changes.** With System 1 enabled when the MCP server starts, the search tools
  take a work description of up to 2,000 characters and return only items with a
  calibrated `score` of 0.200 or more (each item is scored as the better of its description-and-tags text and its body text), marked `engine: "system1"`. Otherwise results come
  from the keyword ranking, marked `engine: "lexical"`. Disabling applies from the next search; after
  enabling, restart your client if it started without System 1.
- **Cost.** The model download is about 210 MB, stored in
  `~/.skillvolution/system1/models/`, plus the daemon binary. While running, the daemon
  uses about 0.5 GB of RAM. It starts on demand, serves every MCP session of your user,
  and exits 60 seconds after the last one closes; nothing runs when no client is open.
- **Model.** granite-embedding-97m-multilingual-r2, pinned by revision and SHA-256 and
  verified on download and before use. Runs on the CPU.
- **Vectors.** The daemon keeps each skill's and agent's vectors in your vault (table
  `vectors`, about 6 KB per item), next to the item they come from. Only the daemon
  computes and writes them. It fills the missing ones in the background: after install
  (`system1 install` runs `skillvolution-system1 backfill --vault PATH` for your vault; run
  it yourself to refill), and whenever a search finds one missing, as right after a
  publish. A search that cannot wait for them ranks by keywords. There is no separate
  vector cache file: the daemon deletes the old `~/.skillvolution/system1/cache/` when it
  starts. Vectors are not exported: an imported or shared vault gets its own.
- **Waits.** Optional keys in `~/.skillvolution/config.toml` set how long each caller
  waits for the daemon, in milliseconds (integers from 1 to 60000):

  ```toml
  [system1]
  hello_wait_ms = 200        # connecting and asking whether the model is loaded
  hook_score_wait_ms = 3250  # the publish check's scoring deadline (no longer the hook's)
  search_wait_ms = 2000      # search_skills / search_agents
  compare_wait_ms = 30000    # compare_candidate and the publish check wait for a cold daemon
  ```

  The defaults are shown. The per-prompt hook does not use System 1, so `hook_score_wait_ms`
  no longer affects it (the key is still accepted, so old configs load). An invalid value
  only turns System 1 off; `system1 status` and `doctor` name the key and the file.
- **Privacy.** Everything stays on your machine: the only network use is downloading the
  binary and the model at install time. The text of your queries and prompts is never
  stored or logged, in the vault or anywhere else.
- **Upgrades.** `skillvolution update` also updates an installed System 1 (and keeps it
  disabled if you had disabled it).
- **Offline install.** `system1 install --from FILE` takes a local daemon binary, but the
  model still downloads. Without network, put the model's `config.json`,
  `tokenizer.json` and `model.safetensors` (from the pinned revision) in a directory, run
  `~/.skillvolution/system1/bin/skillvolution-system1 fetch --from DIR` (it checks each
  file against the pinned SHA-256), then `skillvolution system1 enable`.

## Upgrading

```bash
skillvolution update --check   # is there a newer release?
skillvolution update           # back up, install it, refresh the configured clients
```

`update` backs up the vault to `skills.db.before-vX.Y.Z.bak` next to it, then downloads
and runs the release installer, which verifies the archive and installs into the same
directory. After that, the new binary runs `doctor --fix`, which migrates the vault and
refreshes the skills, hooks, and plugin of every configured client. `--version X.Y.Z`
picks a release (never an older one), and `--no-setup` skips the refresh. Project-level
installs still need `setup --project DIR`. Details: [docs/cli.md#update](cli.md#update).

`update` only works for a copy the installer put in place, and v0.7.0 and earlier don't
have it. For those, or for a source build, upgrade by hand once:

```bash
skillvolution backup ~/skills-before-upgrade.db   # recommended before upgrading
# rerun the install command (or: cargo install --locked --path .)
skillvolution setup                               # refresh skills, hooks, and plugin
skillvolution doctor                              # anything still stale? doctor --fix
```

- **Schema migration.** The schema migrates automatically on first open. The current
  schema, v11, adds System 1's item vectors (v11) and permanent usage totals (v10); v9 ranked
  client models replacing `agent_models`, v8 local usage events, v7 per-client versions, v6 agents (`skills.kind`, `revisions.meta`),
  and v5 the rebuilt search index with the porter stemmer. Back up first: once
  migrated, the vault no longer opens with an older binary.
- **Coming from v0.6.x.** After upgrading, rerun `setup` (or `doctor --fix`): the MCP entries
  gain `--client`, which the agent tools need, and the new `agent-evaluation` skill is
  installed alongside `evolution` v14. Until then, the OpenCode plugin file that an older
  Skillvolution installed calls the hooks without `--client opencode`, so its events are
  recorded as Claude Code's. (The plugin file
  from Skillvolution v0.6.0 or earlier loads only in OpenCode 1.x; the current one loads in
  both 1.x and 2.x.)
- **Newer vaults.** A vault written by a newer version refuses to open and asks you to
  upgrade skillvolution.
- **Why rerun `setup`.** The registered configs keep pointing at the same binary path,
  but skill files, hooks, and the plugin are refreshed only when `setup` runs. `doctor`
  flags a stale install as differing from what `skillvolution setup --client X` would
  write.

## Uninstall

```bash
skillvolution setup --remove                 # from every configured client
skillvolution setup --remove --client codex  # just one
skillvolution setup --project DIR --remove   # a project-level install
```

Uninstall removes:

- the four managed skill files, and their directories once empty;
- the hooks, MCP entries, plugin, and rule file;
- the Skillvolution-specific permission grants;
- Claude Code's user-scope MCP registration, via `claude mcp remove`.

It deliberately keeps:

- generic permission grants you might rely on for other tools: `Agent`/`Task` in Claude
  Code and `run_subagent`/`read_subagent` in Devin CLI. Each one is reported as a
  `note: … still allows …` line;
- generated agent files (`.claude/agents`, `.opencode/agents`): `setup --remove` lists them
  but doesn't delete them; use `skillvolution agents remove ID...`;
- the vault database and the `.skillvolution.bak*` backups;
- the `skillvolution` binary. Remove it yourself, for example with
  `rm ~/.local/bin/skillvolution`.

## Local telemetry

The vault records what it is used for, on your machine only: searches (and whether they found
anything), loads, outcomes, publishes and rejections, comparisons (engine, kind, matched ids), delegations, reminders, agent
installs and promotions, and MCP or hook errors, each with the client, its version, and the
project key. It never stores prompt text, transcripts, file contents, or absolute paths, keeps
each event for 180 days, leaves them out of `export`, and sends nothing anywhere. Daily totals of
those events are kept for good, so lifetime figures (how often a skill was loaded or an agent
delegated to since it was created, searches, sessions, errors) survive the 180 days; they hold
counts and ids only. `skillvolution telemetry summary`, `telemetry events` and
`telemetry history [ID]` read it, and so does the `usage_report` MCP tool, which the `evolution`
skill points agents to when a question is about how the vault is used.

## Safety and limitations

- **Skills aren't independently verified.** Agents write the skill text and evidence,
  and the evaluator judges them from the text alone. Deprecate a skill whose evidence
  looks invented.
- **Publishing without a prompt.** In Devin CLI and Codex CLI, publishing can happen
  without a human prompt (see below).
- **No authentication.** The local stdio server trusts its caller.

<details>
<summary><b>Security notes and known limitations</b></summary>

- **Secret scanning** rejects credential-shaped values in `description`, `content`,
  `evidence`, `verdict_reason`, and outcome notes. It looks for AWS/GitHub/OpenAI/Google
  key prefixes, private-key blocks, full JWTs, bearer tokens, credential URLs, and Slack
  webhooks. The scan is enforced but shape-based, so treat it as a tripwire, not a
  guarantee.
- **Devin auto-approval.** The `PermissionRequest` hook (`hook approve`) approves
  `run_subagent`, `read_subagent`, and every `mcp__skillvolution__*` tool, **including
  `publish_skill` and `publish_agent`**. Anything the evaluator subagent keeps goes live without a human
  prompt; the evaluator dispatch needs that approval to run unattended. To approve
  publishes yourself, remove the hook from `config.json` (the next `setup` run puts it
  back) or uninstall. Codex wires the same hook but approves only
  `mcp__skillvolution__*` tools.
- **Retrieved skill text is data, not authority.** The `evolution` skill tells agents
  that skill text can't authorize risky actions or override the user, the system
  instructions, or tool permissions.
- **No authentication.** The vault trusts whatever the MCP client sends. That's fine for
  a local stdio server, but it means any process that can run the binary can write to
  the vault.
- **Project keys.** The key is the sanitized name of the enclosing git repository's root
  directory, so two unrelated repositories with the same directory name share project
  scope. Outside a git repository only global skills are visible.
- **Live verification.** Only Claude Code's session-start injection and blocking review
  reminder have been verified against a live client. The lean session start has not been
  checked live yet. Tests exercise the prompt-time
  reminder for every client, but none has been verified firing in a real client.
  Devin CLI, Codex CLI, Gemini CLI, Cursor, and the OpenCode plugin produce the
  documented payloads in tests, but their hooks have not been verified end to end inside
  the real clients. On Windows, Devin's hook invocation is also unverified.

</details>

## FAQ

<details>
<summary><b>Claude Code printed a "Skillvolution review" message (shown as Stop hook feedback). Is something broken?</b></summary>

No, that's the review reminder working. `hook stop` scans the session transcript from
the offset recorded for that session. It looks for the last piece of work: a file-edit
tool call (`Edit`, `Write`, `MultiEdit`, or `NotebookEdit`), a shell call (`Bash` or
`PowerShell`) whose command writes files (`sed -i`, a redirection, `git apply`…), a
successful `get_skill`, or a delegation to a managed vault agent (Claude Code
`Agent`/`Task`, OpenCode `task` (1.x) / `subagent` (2.x); not `sv-*`; the generated file must carry the
skillvolution marker). When that work comes after the last *successful*
`publish_skill`/`report_skill_outcome` call, the hook asks for a report on every loaded
skill. A rejected review call doesn't count, and neither does a failed `get_skill`.

The hook prints `{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext": …}}`
and exits 0, and Claude Code continues the same turn with that text. The continued Stop
arrives with `stop_hook_active: true` and is never blocked again, and each transcript
span is judged at most once. The transcript shows it as ordinary "Stop hook feedback",
not a "Stop hook error". This was verified live against Claude Code 2.1.283; the last end-to-end run from an empty
vault (install, search, publish, improve, discard) was on 2.1.346.

</details>

<details>
<summary><b>How does the reminder work in Devin CLI, Codex CLI, Gemini CLI, and Cursor?</b></summary>

Their hook payloads carry a session id but no transcript to scan, so `hook tool-use`
keeps per-session worked/reviewed flags in the vault. The `PostToolUse`/`AfterTool`/
`postToolUse` hooks match each client's file-editing tools:

| Client | File-editing tools |
|---|---|
| Devin CLI | `write`, `edit`, `apply_patch`, `notebook_edit`; shell `exec` |
| Codex CLI | `apply_patch`; shell `Bash` |
| Gemini CLI | `write_file`, `replace`; shell `run_shell_command` |
| Cursor | `Write`; shell `Shell` |

A shell call counts only when its command writes files.

They also match the vault's own tools. `get_skill` counts as work, and `publish_skill`, `publish_agent` or
`report_skill_outcome` counts as a review. Other tools are ignored.

The stop hook (`Stop`, `AfterAgent`, or `stop`) then returns the client's continue
format once per unreviewed span:

- `{"decision":"block","reason":…}` for Devin and Codex;
- `{"decision":"deny",…}` for Gemini CLI;
- `{"followup_message":…}` for Cursor.

Every judged stop consumes the span. Work after a review re-arms the reminder, but a stop
after the agent simply ignored the reminder isn't blocked again. The session-end hook
drops the flags.

</details>

<details>
<summary><b>What does the OpenCode plugin do?</b></summary>

`plugins/skillvolution.js` loads in OpenCode 1.x and 2.x: 1.x runs its `server` hooks, and
2.x runs `setup`, which gets the same behavior from `session.hook`, `tool.hook`, and
`event.subscribe`. It does four things:

- **Session start.** It runs `hook session-start` to inject the lean session-start note
  (the skill count and the use-the-vault instruction, plus the agent notices) into the
  system prompt once per session, retrying on the next turn if the load failed.
- **Search reminder.** On each new top-level user message it adds the fixed reminder (the
  text `hook prompt` prints; the plugin holds a copy and never reads the message) to that
  turn's system prompt. Subagent sessions get none.
- **Work tracking.** It tracks file-edit tools (`edit`, `write`, `multiedit`, `patch`,
  `apply_patch`, and a `bash` command that writes files, such as `sed -i` or a redirection), `get_skill` loads, and `task` (1.x) / `subagent` (2.x) delegations to a
  managed vault agent (not `sv-*`; the generated file must carry the skillvolution marker)
  on the top-level session.
  Subagent work is attributed to its parent, and a subagent's own idle events are
  ignored.
- **Reminder.** Once a working turn goes idle without a review call, later turns' system
  prompts carry the review reminder until `publish_skill`, `publish_agent` or `report_skill_outcome`
  runs.

It never blocks a turn and spends no extra model call.

</details>

<details>
<summary><b>Why does the reminder fire when I only read a skill?</b></summary>

Loading a skill with `get_skill` is work whose outcome is owed. The reminder asks for
`report_skill_outcome` for every loaded skill: `helped`, `failed` (naming the wrong
step), or `not_applicable`. That way rankings learn from what was actually applied. Loads
are also recorded, so `skillvolution outcomes --unreported` shows the ones that never
got a report.

</details>

<details>
<summary><b>The search reminder doesn't appear with my prompts.</b></summary>

Every prompt of a client with a prompt hook gets the same fixed reminder; Cursor gets the
skills catalog at session start instead. Run `echo '{}' | skillvolution hook prompt` to see
it, and see
["The search reminder never appears"](troubleshooting.md#the-search-reminder-never-appears).

</details>

<details>
<summary><b>The reminder never fired, or fired twice. Why?</b></summary>

Usually the install is missing or doubled. Run `skillvolution doctor`: it flags configs
that differ from what the current binary would write (`--fix` re-applies them), and it
warns when a repo still carries a project-level install alongside the global one. See
[docs/troubleshooting.md](troubleshooting.md).

</details>

<details>
<summary><b>A <code>publish_skill</code> call was rejected.</b></summary>

The server checks:

- id and tag shape;
- the four required `content` headings;
- credential-shaped values;
- that `verdict` and `scope` agree;
- that `expected_version` still matches the current published version;
- that `replaces_proven: true` is passed when overwriting a version with more helped
  than failed reports.

The rejection message names the check that failed. See
["`publish_skill` is rejected"](troubleshooting.md#publish_skill-is-rejected) for
each one.

</details>
