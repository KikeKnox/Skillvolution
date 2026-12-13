# Skillvolution

**Shared procedural memory for AI coding agents: what one session learns, the next one applies.**

[![CI](https://github.com/KikeKnox/Skillvolution/actions/workflows/ci.yml/badge.svg)](https://github.com/KikeKnox/Skillvolution/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/KikeKnox/Skillvolution)](https://github.com/KikeKnox/Skillvolution/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)

Skillvolution ships two binaries: `skillvolution`, the CLI, hook runner, and local MCP
server (stdio), and the optional `skillvolution-system1`, a local semantic ranker that
`setup` offers to install. The vault is one SQLite file shared by Claude Code, OpenCode,
Devin CLI, Codex CLI, Gemini CLI, and Cursor.

- **Agents reuse what worked.** Skills reach the agent two ways: a short note at session
  start (a full catalog for Cursor), and its own `search_skills` calls, which a fixed
  reminder printed with each prompt asks for (it never reads the prompt; Cursor has none).
- **Search by meaning, when System 1 is installed.** The agent describes the work it is
  about to do, a local embedding model ranks the vault by meaning, and only items above a
  calibrated score come back. Without System 1, or when it can't answer, a keyword ranking
  takes over.
- **Every applied skill gets a verdict.** Agents report `helped`, `failed`, or
  `not_applicable` for each skill they apply and each agent they delegate to, and ranking
  follows that record.
- **New lessons are compared, then reviewed.** `compare_candidate` runs first: a duplicate
  is discarded, an improvement becomes a merged new version of the skill it improves, and
  anything new is judged on its own by a fresh-context subagent (keep global, keep project,
  or discard). `publish_skill` requires its keep verdict.
- **Vault agents for bounded delegation.** An agent has one bounded role, an output
  contract, and a tier (`high`, `mid`, or `low`). `install_agent` writes it as a Claude
  Code or OpenCode subagent on the model ranked for its tier, each delegation gets a
  verdict, and an agent used in most of your projects is promoted to a per-user install.
- **Local, one file, nothing to host.** No server to host and no account; the vault is one
  file, created on first use and curated from the CLI. System 1 adds a model under
  `~/.skillvolution/system1/`, and its daemon starts on demand, serves every session of
  your user, and exits 60 seconds after the last one closes.
- **One vault for all your machines.** `skillvolution export` writes the whole vault as
  JSON. Keep that file in a git repository or a synced folder, and `skillvolution import`
  on each machine merges in what the others learned. The live database stays on each
  machine's local disk. See
  [docs/guide.md#several-machines](docs/guide.md#several-machines).

## How it works

```mermaid
flowchart TD
    task(["Task or prompt"]) --> retrieve
    subgraph retrieve["1. Retrieve"]
        direction LR
        catalog["Session start<br/>use-the-vault note<br/>(full catalog: Cursor)"]
        suggest["Per-prompt reminder<br/>hook prompt (fixed text)"]
        search["search_skills + get_skill<br/>(System 1 or keyword ranking)"]
        agents["search_agents + install_agent<br/>delegate to a vault agent"]
    end
    retrieve --> apply["2. Apply the procedure<br/>check it with its Verification section"]
    apply --> report["3. report_skill_outcome<br/>helped / failed / not_applicable"]
    report --> reflect{"4. Reflect: verified, non-obvious,<br/>reusable, costly to miss?"}
    reflect -- no --> done(["Done"])
    reflect -- yes --> evaluate{"5. Fresh evaluator subagent<br/>compare_candidate, then the rubric"}
    evaluate -- "duplicate / discard" --> done
    evaluate -- "new or improves: keep global / keep project" --> publish["6. publish_skill<br/>live immediately"]
    publish --> vault[("SQLite vault")]
    report --> vault
    vault -- "ranking: relevance x track record" --> retrieve
```

The loop is the `evolution` skill that `setup` installs into every client
([`assets/evolution/SKILL.md`](assets/evolution/SKILL.md)). Three companion skills are
installed with it: `skill-acquisition` covers the mid-task moment when the agent realizes
it lacks the know-how (search the vault, then research and verify). `skill-evaluation`
gives the evaluator its hard gates, its 16-point rubric, and the exact verdict format;
`agent-evaluation` does the same for a vault agent before `publish_agent`.

```mermaid
flowchart LR
    subgraph clients["AI clients"]
        direction TB
        cc["Claude Code"]
        oc["OpenCode"]
        dv["Devin CLI"]
        cx["Codex CLI"]
        gm["Gemini CLI"]
        cu["Cursor"]
    end
    subgraph bin["skillvolution binary"]
        direction TB
        hooks["hook session-start, prompt,<br/>tool-use, stop, ..."]
        mcp["serve: MCP over stdio<br/>10 tools"]
        cli["CLI: setup, doctor,<br/>publish, curation"]
    end
    clients -- "hooks or OpenCode plugin" --> hooks
    clients -- "MCP tool calls" --> mcp
    you(["You"]) --> cli
    hooks --> db[("skills.db<br/>SQLite, WAL, FTS5")]
    mcp --> db
    cli --> db
    mcp -- "search, compare" --> s1["skillvolution-system1<br/>optional daemon, local<br/>embedding model"]
    s1 -- "item vectors" --> db
```

Its ten MCP tools (`search_skills`, `get_skill`, `report_skill_outcome`, `publish_skill`,
`usage_report`, `search_agents`, `install_agent`, `list_models`, `publish_agent`, `compare_candidate`) are
listed in [docs/cli.md#mcp-tools](docs/cli.md#mcp-tools).

## Quick start

**1. Install.** The installer also runs `skillvolution setup`, which detects your AI
clients and asks which to configure, then offers System 1, the optional local semantic
search (`SKILLVOLUTION_SYSTEM1=0` skips it).

Linux / macOS:

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/KikeKnox/Skillvolution/main/install.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/KikeKnox/Skillvolution/main/install.ps1 | iex"
```

**2. Check the install.**

```bash
skillvolution doctor          # exit 0 = healthy; otherwise it says what to fix
skillvolution doctor --fix    # repair what it safely can, then report again
skillvolution system1 status  # installed / enabled / daemon running
```

**3. Work as usual, then look at what the vault learned.**

```bash
skillvolution list                    # skills visible from this project
skillvolution outcomes                # helped / failed / not applicable / loaded per skill
skillvolution outcomes --unreported   # skills loaded without an outcome report
```

You don't need an init step: the vault database is created the first time it is used.

Installer options (pinning a release, skipping setup, install directory), building from
source, and the supported platforms: [docs/guide.md#install](docs/guide.md#install).

## Supported clients

| Client | `--client` | Session start | Per-prompt reminder | Review reminder | Verified live |
|---|---|---|---|---|---|
| Claude Code | `claude-code` | `SessionStart` hook, lean | `UserPromptSubmit` | Stop hook continues the turn | full loop end to end (2.1.346) |
| OpenCode | `opencode` | plugin, lean | plugin (`chat.message` on 1.x, `session.hook("prompt")` on 2.x) | added to later turns' system prompt; never blocks | — |
| Devin CLI | `devin` | `SessionStart` hook, lean | `UserPromptSubmit` | `{"decision":"block"}` | — |
| Codex CLI | `codex` | `SessionStart` hook, lean | `UserPromptSubmit` | `{"decision":"block"}` | — |
| Gemini CLI | `gemini` | `SessionStart` hook, lean | `BeforeAgent` | `{"decision":"deny"}` | — |
| Cursor | `cursor` | `sessionStart` hook, full catalog | none (its prompt hook can't add context) | `{"followup_message": …}` | — |

Setup detects a client by its CLI on `PATH` (`claude`, `opencode`, `devin`, `codex`,
`gemini`, `cursor-agent`/`cursor`) or by an existing config directory. Exact file
locations: [docs/configuration.md](docs/configuration.md). Hook and plugin behavior:
[docs/integrations.md](docs/integrations.md).

## CLI at a glance

Every command accepts `--db PATH`. `-h` prints the full flags for any command, and
[docs/cli.md](docs/cli.md) covers every flag and exit code.

| Purpose | Command | What it does |
|---|---|---|
| **Use** | `setup [--client …] [--project DIR] [--dry-run]` | Configure clients ([Setup](docs/guide.md#setup)) |
| | `doctor [--json] [--fix]` | Health check of the vault and every client config; `--fix` repairs |
| | `search QUERY [--limit N] [--project KEY] [--json]` | Rank skills like `search_skills` (default limit 20) |
| | `list [--kind skill\|agent] [--project KEY] [--json]` | Every skill (or agent) visible from the project |
| | `get ID [--version N] [--project KEY]` | Print a skill as a `SKILL.md` (an agent as `AGENT.md`) that `publish --replace` accepts; records nothing |
| **Curate** | `publish PATH [--id ID] [--scope global\|project] [--project KEY] [--evidence TEXT] [--replace]` | Publish a `SKILL.md`/`AGENT.md` or a directory of them yourself ([manual publishing](docs/guide.md#publishing-a-skill-manually)) |
| | `show ID [--version N] [--json]` | Status, evidence, and diff against the base revision |
| | `outcomes [ID] [--failing] [--unreported] [--json]` | Per-skill helped / failed / not applicable / loaded / unreported, or one skill's log |
| | `deprecate ID` / `undeprecate ID` | Hide a skill from search without deleting its history, or bring it back |
| | `purge ID [--version N] [--force]` | Permanently delete a skill or one revision, with its outcomes and loads; refuses skills agents list unless `--force` |
| | `agents models\|promotion\|add\|remove\|sync\|import …` | Generate subagent files from the vault, rank their models ([Subagents](docs/guide.md#subagents)) |
| | `telemetry summary\|events\|history` | Read the local usage telemetry ([Local telemetry](docs/guide.md#local-telemetry)) |
| **Maintain** | `update [--check] [--version X.Y.Z] [--no-setup]` | Back up the vault, install the latest release, refresh the configured clients ([Upgrading](docs/guide.md#upgrading)) |
| | `backup PATH` | Consistent copy of the live database (`VACUUM INTO`; PATH must not exist) |
| | `export [-o FILE]` / `import FILE` | Whole vault as JSON / merge an export back (atomic; a conflict aborts) |
| | `relocate PATH` | Move the vault and repoint every global client config |
| | `system1 install\|remove\|enable\|disable\|status` | Optional local semantic ranking for `search_skills` and `search_agents` (a model download of a few hundred MB) ([System 1](docs/guide.md#system-1)) |
| | `setup --remove [--client …]` | Uninstall ([Uninstall](docs/guide.md#uninstall)) |
| *Internal* | `serve`, `hook …` | Started by the clients: the MCP server and the hook entry points |

## Safety

- **Skills aren't independently verified.** Agents write the skill text and evidence,
  and the evaluator judges them from the text alone. Deprecate a skill whose evidence
  looks invented.
- **Publishing without a prompt.** In Devin CLI and Codex CLI, publishing can happen
  without a human prompt.
- **No authentication.** The local stdio server trusts its caller.

Details, Devin's auto-approval, and known limitations:
[docs/guide.md#safety-and-limitations](docs/guide.md#safety-and-limitations).

## Development

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked --workspace
cargo test --locked --test retrieval_eval -- --nocapture   # retrieval benchmark report
```

The retrieval benchmark queries a fixed, generic vault (`tests/fixtures/retrieval/`) with
realistic English and Spanish prompts and agent-style keyword queries. It measures
explicit search (recall@1, recall@3, MRR) and the lexical relevance gate (correct, wrong, extra, and
false-positive matches), prints every miss, and fails on regressions. The fixtures
are never tuned to the results: when a query fails, retrieval changes, not the benchmark.
Run it for the current numbers; the floors it enforces live in `tests/retrieval_eval.rs`.

See [CONTRIBUTING.md](CONTRIBUTING.md) for building, testing, adding a client, and
releasing.

## Documentation

| Doc | Contents |
|---|---|
| [docs/guide.md](docs/guide.md) | Install options, setup, System 1, subagents, manual publishing, curation, doctor, upgrading, uninstall, safety, FAQ |
| [docs/cli.md](docs/cli.md) | Every command, flag, exit code, and the MCP tools |
| [docs/configuration.md](docs/configuration.md) | Environment variables and file locations |
| [docs/integrations.md](docs/integrations.md) | Exactly what `setup` writes per client |
| [docs/architecture.md](docs/architecture.md) | Modules, data model, ranking, migrations |
| [docs/troubleshooting.md](docs/troubleshooting.md) | Symptom, cause, fix |
| [CHANGELOG.md](CHANGELOG.md) | Release notes |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development and releasing |

## License

[MIT](LICENSE)
