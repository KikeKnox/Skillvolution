# Contributing

## Prerequisites

- **Rust 1.88+** (`rust-version` in `Cargo.toml`; edition 2024). CI checks
  the MSRV with `cargo check --locked --all-targets` on 1.88 and builds on
  stable.
- **Node.js 26+** (optional) — `node --check` on the rendered OpenCode
  plugin (`assets/opencode/skillvolution.js`).
- **shellcheck** (optional) — for `install.sh` and `scripts/release.sh`.

## Build, test, lint

Exactly what CI runs (`.github/workflows/ci.yml`):

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo build --locked --all-targets
cargo build --locked -p skillvolution-system1
cargo test --locked --workspace --no-fail-fast
cargo check --locked --all-targets   # also on Rust 1.88 (MSRV job)
shellcheck install.sh scripts/release.sh
```

Plugin syntax check (mirrors the CI job):

```bash
sed -e 's|__SKILLVOLUTION_BIN__|"/usr/bin/skillvolution"|g' \
    -e 's|__SKILLVOLUTION_DB__|"/tmp/skillvolution.db"|g' \
    -e 's|__SKILLVOLUTION_PROJECT_KEY__|null|g' \
    assets/opencode/skillvolution.js > /tmp/skillvolution.mjs
node --check /tmp/skillvolution.mjs
```

Tests run on Linux, macOS, and Windows in CI; fmt/clippy run on Linux only.
A musl job also builds both binaries for `x86_64-unknown-linux-musl` and
`aarch64-unknown-linux-musl`.

## Test layout

`tests/` — files share helpers via `tests/support/mod.rs` (the System 1 tests also via `tests/system1_common/mod.rs`):

| File | Covers |
|---|---|
| `core_vault.rs` | Publish validation (ids, tags, sections, secrets), revisions, deprecate, outcomes — in-process against `Vault` |
| `core_mcp.rs` | MCP server over stdio: initialize, tools/list, tools/call against a spawned binary |
| `core_gaps.rs` | MCP and CLI edge cases (ping, unknown methods, malformed calls) |
| `core_cli.rs` | CLI commands end-to-end (`show`, `deprecate`, `outcomes`, help, error paths) via the built binary |
| `core_concurrency.rs` | Concurrent opens/publishes, busy-timeout behavior, atomic hook flags |
| `hook.rs` | Claude transcript scanning and flag-tracked client hooks (`tool-use`/`stop`/`session-end`/`approve`) |
| `setup.rs` | Project-scope setup for Claude/OpenCode in-process: merges, backups, idempotence, conflict rejection |
| `setup_global.rs` | Global setup via the built binary with `HOME`/`XDG_CONFIG_HOME`/`CLAUDE_CONFIG_DIR`/`PATH` pinned |
| `setup_remove.rs` | `setup --remove` and `setup --dry-run` |
| `setup_codex.rs`, `setup_gemini.rs`, `setup_cursor.rs` | Per-client setup: project scope in-process, global scope via the binary |
| `agents_cli.rs` | `agents` subcommands, `list --kind`, `get`/`publish` of agents, via the built binary |
| `agents_generate.rs` | Agent file rendering (Claude Code, OpenCode), markers, `add`/`sync`/`remove` against fixtures in `tests/fixtures/agents/` |
| `plugin.rs` | OpenCode plugin: project-key propagation and syntax sanity |
| `doctor.rs` | `doctor` checks via the built binary |
| `location.rs` | `SKILLVOLUTION_DB` precedence and `relocate`, via the built binary |
| `transfer.rs` | `purge`, `export`/`import`, `backup` |
| `agents_session.rs` | What `hook session-start` does about agents: the catalog's agents block, refresh of stale managed files, the daily promotion |
| `config.rs` | Loading `~/.skillvolution/config.toml`: missing or empty file, relative `vault` paths |
| `events.rs` | Local usage telemetry: which events the code paths record and what they leave out (prompts, notes, credentials, absolute paths) |
| `hook_prompt.rs` | `hook prompt`: the fixed reminder that never reads the prompt |
| `mcp_agents.rs` | The MCP agent tools (`search_agents`, `install_agent`, `list_models`, `publish_agent`) and the server's `--client` |
| `mcp_system1.rs` | `search_skills`/`search_agents` with System 1 enabled (fake scorer) and the lexical fallback |
| `retrieval_eval.rs` | Retrieval benchmark on the fixed vault in `tests/fixtures/retrieval/` |
| `system1_cli.rs` | `system1 install\|remove\|enable\|disable\|status`, each test in its own HOME |
| `system1_client.rs` | The client against the real daemon binary (fake scorer) and against a daemon that never answers |
| `system1_config.rs` | The `[system1]` waits in `config.toml`: defaults, valid values, what a bad value does |
| `system1_version.rs` | The daemon and the main binary report the same version |
| `telemetry.rs` | `telemetry summary`/`events` and the MCP `usage_report` tool |
| `update.rs` | `skillvolution update` refusals that need no network |

In-process tests use `skillvolution::setup`/`Vault` directly; tests that
need to pin process-global state (env vars, stdin, PATH) spawn the built
binary.

## Conventions

- `cargo fmt` before committing; clippy runs with `-D warnings`.
- Always pass `--locked`; update `Cargo.lock` in the same commit when you
  change dependencies.
- `assets/evolution/SKILL.md` carries a managed-version marker
  (`skillvolution-managed:evolution:vN`); bump `N` whenever the file
  changes — it's what `setup` uses to recognize and refresh its own
  installed copies.
- `CLAUDE.md` is gitignored — don't commit it.
- Client configs are written atomically with backup + rollback; preserve
  that property (see `setup/fs_safe.rs`, `setup/mod.rs::write_all`).
- Hooks must keep failing open: print to stderr, exit 0.

## Adding a client

1. Add a `ClientKind` variant in `src/clients/mod.rs` (its `token`/`display_name`
   arms there, and its `detect` and `--client` `parse` arms in
   `src/setup/client.rs`).
2. Add `src/setup/<name>.rs` implementing `global_dir()`, `changes(scope,
   bin, db)`, and `removals(scope, notes)` — return `Change`/`Edit` lists;
   never write directly.
3. Wire it into the inspect/global/remove arms (`setup/inspect.rs`,
   `setup/global.rs`, `setup/remove.rs` including `summary_line`).
4. If the client has lifecycle hooks, add it to `HookClient` in
   `src/cli/hook.rs` (work tools, session-id extraction, output shape) and reuse
   `setup/hooks.rs` to build entries.
5. Add `tests/setup_<name>.rs` following the per-client pattern above.

## Release process

1. Put the release notes under `## [Unreleased]` in `CHANGELOG.md`, with
   everything committed and pushed to an up-to-date `main`.
2. Run `scripts/release.sh X.Y.Z` (`--dry-run` first to check without
   changing anything). It needs `dist` on PATH
   (`cargo install cargo-dist --locked`). It checks that you are on a clean,
   up-to-date `main`, that `X.Y.Z` is greater than the current version and
   its tag is free, that Unreleased has content, and that
   `system1/calibration.json` is fitted (`"fitted": true`). Then it bumps
   `Cargo.toml`, `system1/Cargo.toml` and `Cargo.lock`, turns Unreleased into
   `## [vX.Y.Z]` with the date on its own line below (`_YYYY-MM-DD_`; `dist`
   uses that heading verbatim as the GitHub release title, so nothing else may
   go on it), checks the title with
   `dist manifest --tag vX.Y.Z --output-format=json`
   (`announcement_title`), runs `cargo build --locked`, asks for
   confirmation, commits `Release vX.Y.Z`, creates the annotated tag, and
   pushes `main` and the tag. Without a terminal, set
   `SKILLVOLUTION_RELEASE_YES=1` instead of the prompt.
3. Pushing the tag starts the release workflow.
4. `cargo dist` (`dist-workspace.toml`) builds the release binaries for
   Linux (glibc + musl, x86_64/aarch64), macOS (x86_64/aarch64), and Windows
   (x86_64). The release workflow is gated on CI via
   `plan-jobs = ["./ci"]` — a tag only releases code that passed tests. The
   generated `release.yml` alone doesn't enforce that: a failed CI leaves the
   build jobs "skipped", which its `host` job accepts, so it would publish a
   release with no binaries. `host` is therefore hand-edited to require
   `needs.custom-ci.result == 'success'`, and `dist-workspace.toml` sets
   `allow-dirty = ["ci"]` so `dist plan` accepts that edit. If you rerun
   `dist init`/`dist generate`, reapply the edit before committing. The same
   release ships `skillvolution-system1-<target>` archives (with `.sha256`) for
   every target, which `skillvolution system1 install` downloads.
5. The release publishes `install.sh` and `install.ps1`; installers support
   `SKILLVOLUTION_VERSION`, `SKILLVOLUTION_INSTALL_DIR`, `SKILLVOLUTION_NO_SETUP`,
   `SKILLVOLUTION_NO_INPUT`, and `SKILLVOLUTION_SYSTEM1` (read by `setup`);
   `install.sh` also reads `SKILLVOLUTION_NO_MODIFY_PATH`.
