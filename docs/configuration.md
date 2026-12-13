# Configuration

Skillvolution has no config file of its own. Everything it needs is the vault database
path plus what `setup` writes into each client's own configuration. This page lists the
environment variables it reads, the file locations per client, the default database
path, and how the project key is derived.

## Environment variables

Variables the `skillvolution` binary reads:

| Variable | Used by | Effect | Default |
|---|---|---|---|
| `SKILLVOLUTION_DB` | every command | Vault database path. `--db` wins over it; a relative value resolves against the current directory. | `~/.skillvolution/skills.db` (below) |
| `SKILLVOLUTION_NO_INPUT` | `setup` | Any non-empty value forces the non-interactive path: every detected client is configured and the default database path is kept, with no prompts. | unset (prompts on a terminal) |
| `SKILLVOLUTION_SYSTEM1` | `setup` | Whether global setup installs System 1 when it is not installed: `0`/`false`/`no` skips it, `1`/`true`/`yes` installs it without asking. Any other value is warned about and ignored. An installed System 1 is never touched. | unset (asks on a terminal; installs without one) |
| `SKILLVOLUTION_CLAUDE_TIMEOUT_SECS` | `setup`, `doctor` | Seconds a `claude mcp …` call may run before being killed. | `30` |
| `CLAUDE_CONFIG_DIR` | `setup`, `doctor` | Claude Code's config directory. | `~/.claude` |
| `CLAUDE_PROJECT_DIR` | `serve`, `hook session-start`, `hook prompt` | Fallback project root for project-key detection when the working directory isn't inside a git repo. Set by Claude Code. | unset |
| `CODEX_HOME` | `setup`, `doctor` | Codex CLI's config directory. | `~/.codex` |
| `GEMINI_CLI_HOME` | `setup`, `doctor` | Substitutes for the *home* directory `~/.gemini` is computed from — the config dir is `<value>/.gemini`. | `HOME` |
| `XDG_CONFIG_HOME` | `setup`, `doctor` | OpenCode's config base — honored only when set to an absolute path. | `~/.config/opencode` |
| `XDG_DATA_HOME` | every command | Only locates a vault from an earlier release (below) — honored only when set to an absolute path. | `~/.local/share` |
| `HOME` | every command | Home directory. | — |
| `USERPROFILE` | every command | Home-directory fallback when `HOME` is unset (Windows). | — |
| `APPDATA` | `setup`, `doctor` | Devin CLI's config base on Windows (`%APPDATA%\devin`). | — |
| `LOCALAPPDATA` | every command | Only locates a vault from an earlier release on Windows (`%LOCALAPPDATA%\skillvolution`). | falls back to `XDG_DATA_HOME`/`HOME` |
| `PATH` | `setup`, `doctor` | Client detection (each client's CLI) and resolving the `claude` CLI for MCP registration. | — |
| `GITHUB_TOKEN` | `update` | Sent with the GitHub release queries, which lifts the unauthenticated API rate limit. | anonymous |
| `AXOUPDATER_CONFIG_PATH` | `update` | Directory holding the install receipt (`skillvolution-receipt.json`) that the installer wrote. | `$XDG_CONFIG_HOME/skillvolution`, else `~/.config/skillvolution` (`%LOCALAPPDATA%\skillvolution` on Windows) |

Variables the installers read (they are not read by the binary itself):

| Variable | Used by | Effect | Default |
|---|---|---|---|
| `SKILLVOLUTION_VERSION` | `install.sh`, `install.ps1` | Release version to install (`0.3.0` or `v0.3.0`). | latest release |
| `SKILLVOLUTION_NO_SETUP` | `install.sh`, `install.ps1` | Set to `1` to skip running `skillvolution setup` after the install. | setup runs |
| `SKILLVOLUTION_NO_INPUT` | `install.sh`, `install.ps1` | Passed through to `setup`: configure every detected client without prompting. | prompts when a terminal exists |
| `SKILLVOLUTION_SYSTEM1` | `install.sh`, `install.ps1` | Passed through to `setup`: `0` skips System 1, `1` installs it without asking. | asks on a terminal |
| `SKILLVOLUTION_INSTALL_DIR` | `install.sh`, `install.ps1` | Directory the binary is expected in (passed to the release installer). | `~/.local/bin` |
| `SKILLVOLUTION_NO_MODIFY_PATH` | `install.sh` | Set to `1` to skip adding the install dir to `PATH` (handled by the release's cargo-dist installer). | PATH is updated |

## File locations

`setup` writes into each client's own config directory (global mode) or into the project
directory (`--project DIR`, project mode). Every client also gets four managed skills at
`<dir>/skills/<name>/SKILL.md`: `evolution`, `skill-evaluation`, `skill-acquisition`, and
`agent-evaluation`.

| Client | Global config directory | Global files | Project files (under `DIR`) |
|---|---|---|---|
| Claude Code | `$CLAUDE_CONFIG_DIR`, else `~/.claude` | `settings.json` (hooks + `permissions.allow`); MCP registered via `claude mcp add-json --scope user` (not a file) | `.claude/settings.local.json`, `.mcp.json`; also removes the legacy `CLAUDE.md` marker block |
| OpenCode | `$XDG_CONFIG_HOME/opencode` when absolute, else `~/.config/opencode` | `opencode.json` (or an existing `opencode.jsonc`), `AGENTS.md`, `plugins/skillvolution.js` | `opencode.json` and `AGENTS.md` at the root, `.opencode/plugins/skillvolution.js` (`opencode.jsonc` refused) |
| Devin CLI | `~/.config/devin` on Linux/macOS, `%APPDATA%\devin` on Windows | `mcp_config.json`, `config.json` (permissions + hooks), `AGENTS.md` | `.devin/mcp_config.json`, `.devin/config.json`, `AGENTS.md` at the root |
| Codex CLI | `$CODEX_HOME`, else `~/.codex` | `config.toml` (`[mcp_servers.skillvolution]`), `hooks.json`, `AGENTS.md` | `.codex/config.toml`, `.codex/hooks.json`, `AGENTS.md` at the root |
| Gemini CLI | `$GEMINI_CLI_HOME/.gemini`, else `~/.gemini` | `settings.json` (MCP entry + hooks), `GEMINI.md` | `.gemini/settings.json`, `GEMINI.md` at the root |
| Cursor | `~/.cursor` | `mcp.json`, `hooks.json`, `cli-config.json` (`permissions.allow`) | `.cursor/mcp.json`, `.cursor/hooks.json`, `.cursor/cli.json`, `.cursor/rules/skillvolution.mdc` |

On Windows, `~` resolves through `USERPROFILE` when `HOME` is unset.

Notes:

- The managed skill files live at `<config dir>/skills/<name>/SKILL.md` globally and
  `.<dir>/skills/<name>/SKILL.md` in a project (e.g. `.claude/skills/…`,
  `.codex/skills/…`), for each of `evolution`, `skill-evaluation`,
  `skill-acquisition`, and `agent-evaluation`. Each carries its own `skillvolution-managed:<name>:vN` marker;
  a file at one of those paths without it is refused by `setup` and skipped by
  `setup --remove`.
- `AGENTS.md` carries the same marker block for OpenCode, Devin, and Codex — shared, so
  it's written once per scope however many of those clients are configured. Gemini CLI
  uses `GEMINI.md`, Cursor uses a `.cursor/rules/skillvolution.mdc` rule file (project
  mode only — Cursor has no global rules file, so globally the skills plus the
  SessionStart catalog are the only trigger).
- MCP server entries all run `<bin> --db <db> serve` plus `--project <key>` in project
  mode (no global entry passes `--project`), then `--client <token>` naming the client
  that runs it. They differ only in container:
  `.mcp.json`/Cursor `mcp.json`/Devin `mcp_config.json` use `mcpServers.skillvolution`;
  OpenCode uses `mcp.skillvolution` with `"type": "local"`; Codex uses
  `[mcp_servers.skillvolution]` in TOML. In project mode `--project <key>` is also baked
  into the OpenCode plugin and the `SessionStart` and prompt hooks and Claude Code's
  `Stop` hook.
- Setup's backups sit next to each edited file as `NAME.skillvolution.bak`,
  `.bak.1`, `.bak.2` (three slots, newest first). Fully managed files get no backup.

## Vault database path

`--db PATH` > `SKILLVOLUTION_DB` > `vault` in `~/.skillvolution/config.toml` >
`~/.skillvolution/skills.db` (`USERPROFILE` standing in for `HOME` when unset).

`relocate` and global `setup` also write `vault` there, as the vault they point the
clients at, so commands run without `--db` follow it; global setup skips this when that
vault is the default path.

Earlier releases kept the vault elsewhere, and an existing vault is not moved. When
`~/.skillvolution/skills.db` doesn't exist, no `vault` is set and a vault is found at the
earlier default, the first command records its path once as `vault` in `config.toml` and
keeps using it. That earlier default is:

| Platform | Earlier default |
|---|---|
| Linux / macOS | `$XDG_DATA_HOME/skillvolution/skills.db` when `XDG_DATA_HOME` is an absolute, non-empty path; otherwise `~/.local/share/skillvolution/skills.db` |
| Windows | `%LOCALAPPDATA%\skillvolution\skills.db`; if `LOCALAPPDATA` is unset, the Linux / macOS logic; if that path doesn't exist but `%USERPROFILE%\.local\share\skillvolution\skills.db` does, that one |

The database and its parent directory are created on first open; the schema migrates
automatically. A database written by a newer version refuses to open. See
[guide.md](guide.md#where-the-vault-lives) for `relocate` and the network-filesystem
warning.

## System 1

```toml
# ~/.skillvolution/config.toml
[system1]
enabled = true
hello_wait_ms = 200         # optional: connecting to the daemon and asking if its model is loaded
hook_score_wait_ms = 3250   # optional: the scoring deadline of the publish check (the per-prompt hook no longer scores)
search_wait_ms = 2000       # optional: search_skills / search_agents
compare_wait_ms = 30000     # optional: compare_candidate and the publish check, which wait for a cold daemon to load its model
```

`enabled` turns on the local semantic ranking of `search_skills` and `search_agents`
(see [guide.md](guide.md#system-1)). Absent means `false`. `skillvolution system1
install`, `enable`, `disable` and `remove` write it, preserving the rest of the file.
The MCP server reads it before every search: disabling applies from the next search, but
enabling only reaches a server that started with System 1 enabled (restart the client
otherwise, so the search tools ask for work descriptions). System 1 also needs the daemon
binary at
`~/.skillvolution/system1/bin/`: enabled without it, the search stays lexical. The model
lives in `~/.skillvolution/system1/models/`.

The `*_wait_ms` keys are how long each caller waits for the daemon, in milliseconds,
integers from 1 to 60000; the values above are the defaults. The per-prompt hook does not
use System 1 any more (it prints a fixed reminder and never reads the prompt), so
`hook_score_wait_ms` no longer affects it; it is still accepted, so old configs load, and now
only bounds the scoring of the check `publish_skill` runs from the CLI. An invalid value only
disables System 1 (searches go lexical); `skillvolution system1 status` and `doctor` name the
key and the file.

## Project key

`serve`, `search`, `get`, `publish`, `agents`, the `hook` commands, and `publish_skill`'s `scope: "project"` resolve the
project key as follows:

1. An explicit `--project KEY` wins.
2. Otherwise the sanitized name of the enclosing git repository's root directory —
   detected from the process's working directory, falling back to `CLAUDE_PROJECT_DIR`
   when the working directory isn't inside a repo. A git worktree resolves to the main
   repository's name; a submodule resolves to its own directory name.
3. Outside a git repository there is no key: only global skills are visible and
   project-scoped publishes are refused.

Sanitization keeps lowercase ASCII letters and digits, collapses every other run of
characters into a single `-`, trims leading/trailing hyphens, and truncates to 64 bytes;
a name that leaves nothing has no key (`__café__` → `caf`).

Two consequences worth knowing: `setup --project DIR` defaults the key to `DIR`'s own
sanitized name, which differs from runtime detection when `DIR` is a subdirectory of a
larger repo; and two unrelated repositories that share a directory name share a project
scope.
