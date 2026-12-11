# Architecture

Skillvolution is a single Rust binary (`skillvolution`) that stores reusable
"skills" (verified lessons) in a SQLite vault, serves them to agent clients
over MCP (JSON-RPC on stdio), and wires each client up via `setup` and
client hooks.

## Module map

### CLI / entry

| Module | Role |
|---|---|
| `skill_file.rs` | SKILL.md / AGENT.md frontmatter parser and YAML scalar quoting |
| `agents/` | Per-client agent files, split by seam: `mod.rs` (`Target`, `RETIRED_BUILTINS`), `models.rs` (tier to model mapping), `resolve.rs` (`Agent`, `resolve`), `render.rs` (rendering, hash), `marker.rs` (marker, file state), `plan.rs` (what to write, placement), `install.rs` (the shared `install` behind `agents add` and `install_agent`, `remove`), `sync.rs` (`sync`, session refresh), `import.rs` |
| `agent_session.rs` | What session start does about agents: refresh stale managed files, retire project copies of promoted agents, promote heavily used agents once a day, and print the upkeep notices |
| `clients/` | The client registry: one `ClientSpec` per client (`clients/<client>.rs`: detection, setup, hooks, agent generation) and `version.rs` (per-version `Caps`, `<cli> --version` detection). Code that works on every client iterates `ClientKind::ALL` and reads the spec |
| `main.rs` | `Cli` and `main()`: the top-level command dispatch |
| `cli/` | Binary-private: `args.rs` (clap types), `agents.rs` (`agents` subcommands), `publish.rs` (`publish`, `get`, `list` output), `hook.rs` (`hook` subcommands), `common.rs` (db, project detection, stdin and JSON helpers) |
| `lib.rs` | Re-exports the modules so integration tests and the binary share them |

### MCP

| Module | Role |
|---|---|
| `mcp/` | JSON-RPC server over stdio, split by seam: `mod.rs` (`serve` loop, tool argument types, `initialize`), `tools.rs` (the ten tool schemas behind `tools/list`), `dispatch.rs` (`tools/call`: argument validation, `publish_agent`, `usage_report`) |
| `mcp_agents.rs` | The MCP agent tools behind `search_agents`, `install_agent` (the shared `agents::install`) and `list_models`; never return an agent's body |
| `git_exclude.rs` | Keeps agent files written inside a project out of git: anchored lines in a marked block of `.git/info/exclude` (the common git dir for worktrees), removed on uninstall |

### Hooks

| Module | Role |
|---|---|
| `hook/` | The hook implementations, split by job: `mod.rs` (re-exports), `suggest.rs` (System 1 first, then prompt keywords, relevance gate, `prompt`), `session.rs` (`session-start` catalog), `reminder.rs` (Stop and review reminders, Claude transcript scan, work/delegation tools), `clients.rs` (Devin and the flag-tracked clients: `tool-use`, `stop`, `session-end`, `approve`) |

### Vault

| Module | Role |
|---|---|
| `vault/mod.rs` | `Vault` connection setup, pragmas, retention, deprecate/undeprecate |
| `vault/schema.rs` | `SCHEMA`, the ordered `MIGRATIONS` chain, schema version and `application_id`, `migrate` |
| `vault/validate.rs` | Validation helpers: ids, tags, text, sections, secret detection; tag join/split |
| `vault/schema.sql` | Table/view definitions for the initial schema |
| `vault/search.rs` | FTS5 search, ranking, catalog listing |
| `vault/revisions.rs` | Publish logic: versioning, scope, optimistic concurrency, proven-version guard |
| `vault/agent.rs` | Agent metadata (`AgentMeta`), tiers/efforts/tools, validation, reserved ids |
| `vault/client_model.rs` | `client_models`: ranked, enable-able models per client and tier; `agents models` |
| `vault/client_version.rs` | `client_versions`: the version each client reported at the last setup, read by hooks and `list_models` |
| `vault/events.rs`, `vault/telemetry.rs` | The local `events` table (recording, retention) and its `summary`/`events` queries behind `telemetry` and `usage_report` |
| `vault/promotion.rs` | Promotion thresholds (compiled defaults, overrides in `vault_meta`) and the pure evaluation over usage events |
| `vault/outcomes.rs` | Outcome recording and listing (`helped`/`failed`/`not_applicable`) |
| `vault/transfer/` | `mod.rs` (export document types, `backup` via `VACUUM INTO`), `purge.rs` (`purge`, search index rebuild), `json.rs` (`export_json`, `import_json`) |
| `vault/location.rs` | Default vault path; network-filesystem detection (advisory) |

### Setup / clients

| Module | Role |
|---|---|
| `setup/mod.rs` | `Scope`, `Change`/`Edit` model, atomic apply with rollback, `setup`/`--remove`/`--dry-run` orchestration; `SKILLS`, the table of managed skills (`evolution`, `skill-evaluation`, `skill-acquisition`, `agent-evaluation`) embedded from `assets/<name>/SKILL.md` |
| `setup/client.rs` | `ClientKind` enum, client sets, per-client `global_dir`/`changes`/`removals` dispatch |
| `setup/common.rs` | Shared pieces: config dirs from env, the managed skills' changes/removals (one per `SKILLS` entry) and `AGENTS.md` block, MCP server argv |
| `setup/fs_safe.rs` | Atomic file writes with backup; per-skill ownership checks (`check_skill`/`is_our_skill` by marker name); strict-JSON load/merge/remove helpers; unit tests in `fs_safe/tests.rs` |
| `setup/hooks.rs` | Builds hook entries for all clients; own entries are recognized by command text so reruns replace instead of duplicating |
| `setup/permissions.rs` | Permission grants merged into client settings (subagent dispatch + MCP tools) |
| `setup/plugin.rs` | Embeds `assets/opencode/skillvolution.js` with `--bin`/`--db` substitution; a test pins the plugin's `REVIEW_REMINDER` to `hook::STOP_REASON` |
| `setup/claude.rs` | Claude Code: settings, `.mcp.json`, skill install, legacy `CLAUDE.md` cleanup |
| `setup/claude_cli.rs` | Shelling out to `claude mcp add-json/remove/get` for user-scope MCP registration |
| `setup/opencode.rs` | OpenCode: `opencode.json`/`opencode.jsonc`, permissions, plugin |
| `setup/devin.rs` | Devin CLI: `mcp_config.json`, `config.json`, `AGENTS.md` |
| `setup/codex.rs` | Codex CLI: `config.toml`, `hooks.json`, `AGENTS.md` |
| `setup/gemini.rs` | Gemini CLI: `settings.json`, `GEMINI.md` |
| `setup/cursor.rs` | Cursor: `mcp.json`, `hooks.json`, `cli.json`, rules file (no prompt hook: `beforeSubmitPrompt` cannot inject context) |
| `setup/global.rs` | Global-scope orchestration: client detection, `claude mcp` registration |
| `setup/inspect.rs` | Read-only inspection `doctor` uses to compare files against what setup would write; reads each managed skill's marker version |
| `setup/remove.rs` | `setup --remove` planning and diff printing |
| `setup/prompt.rs` | Interactive client selection via `/dev/tty`; `SKILLVOLUTION_NO_INPUT` handling |

### Doctor / relocate

| Module | Role |
|---|---|
| `doctor/` | Health checks, read-only unless `--fix`: `mod.rs` (`run`, report types), `database.rs` (vault and search index), `clients.rs` (client configuration, versions), `agents.rs` (agent files, promotion), `repair.rs` (`--fix`) |
| `relocate.rs` | Move the vault file and repoint client configs |
| `update.rs` | Self-update: back up the vault, run the release installer through `axoupdater` (install receipt), then the new binary's `doctor --fix` |
| `project.rs` | Derive the project key from the enclosing git repository |

## Data model

From `src/vault/schema.sql` (current schema v11):

| Table / view | Purpose |
|---|---|
| `skills` | One row per skill `id`; `scope` (`global`/`project`, fixed at first publish), `deprecated` flag, `fts_rowid` |
| `revisions` | Every published version: `id`, `version`, `description`, `tags` (JSON), `content`, `evidence`, `expected_version`, `status` (`published`, or `superseded` for a legacy draft/rejected revision), timestamps and review fields |
| `outcomes` | Agent reports: `id`, `version`, `result` (`helped`/`failed`/`not_applicable`), `note`, `project`, `created_at` |
| `loads` | Successful MCP `get_skill` calls: `id`, `version`, `project`, `created_at`; at most one row per revision, project and UTC day. Local telemetry: not exported or imported |
| `hook_state` | Claude Code transcript offsets (incremental Stop scan) |
| `devin_hook_state` | Per-session `worked`/`reviewed` flags; used by every flag-tracked client (Devin, Codex, Gemini, Cursor) |
| `skills_fts` | FTS5 index over id/description/tags/content, `porter unicode61 remove_diacritics 2` (English stemming on text and queries alike) |
| `skills.kind` | `skill` (default) or `agent`; fixed at an id's first publish |
| `revisions.meta` | JSON agent metadata (`role`, `tier`, `effort`, `tools`, `skills`); NULL for skills |
| `client_models` | Ranked models per `(client, tier)`: `provider` (empty = unknown), `model`, `effort`, `priority` (lower first), `enabled`; replaces `agent_models`; local, not exported |
| `client_versions` | `client` -> `version`, `detected_at`: what `<cli> --version` reported at the last setup; local, not exported |
| `events` | Local usage telemetry: `at`, `client`, `client_version`, `project`, `session`, `kind`, `subject`, `version`, `data` (JSON). Rows older than 180 days are pruned, at most once a day; never exported or sent anywhere (see [Telemetry](#telemetry)) |
| `event_counts` | Permanent daily totals of `events`: `day`, `kind`, `client`, `project`, `subject`, `version`, `detail`, `n`. `detail` is a short label from the event's data (search: `empty`; delegation: the model; outcome: the result; errors: `tool-or-hook:class`); each search adds a `search_result` row per returned id and each suggestion a `suggested` row per skill. Counts and ids only; never pruned or exported |
| `event_totals` | Permanent all-time totals, the same rows without `day`, `client` and `project`: `kind`, `subject`, `version`, `detail`, `n`, and the exact `first_at`/`last_at`. Both tables are kept by the `events_count` trigger in the same transaction as each event |
| `vectors` | System 1's item vectors: `id`, `version`, `slot` (0 = description and tags, 1 = start of the body, as `protocol::item_texts`), `model` (the pinned `repo@revision`), `text_version`, `dim`, `vector` (little-endian f32). Derived data: only the System 1 daemon writes rows, the main binary only creates the table; dropped with their revision; not exported or imported |
| `vault_meta` | Small key/value store: the daily prune and promotion run markers, promotion threshold overrides, the promoted agents |
| `current_skills` | View (exposes `kind` and `meta`): each skill's latest published revision plus its helped/failed/not_applicable counts, and `prior_helped`/`prior_failed` from the immediately preceding published version (0 if none) |

## Schema versioning and migrations

- Current version: **v10**. Ordered `MIGRATIONS` chain in `src/vault/schema.rs`:
  - v1 → v2: add `devin_hook_state`.
  - v2 → v3: FTS rows addressed by `rowid`; one outcome per skill/version/project/UTC day; legacy drafts retired; hook-state timestamp columns and pruning support.
  - v3 → v4: `loads` table; `current_skills` recreated with `prior_helped`/`prior_failed`.
  - v4 → v5: `revisions` rebuilt with `status IN ('published', 'superseded')`; any remaining `draft`/`rejected` row becomes `superseded` with its `review_note` prefixed `legacy <status>` (`legacy <status>: <old note>`); `current_skills` recreated unchanged; `skills_fts` dropped and recreated with the `porter` tokenizer, repopulated from `current_skills` keyed by `skills.rowid`, and `fts_rowid` reset (as v3 did).
  - v5 → v6: `skills.kind` (`skill`/`agent`, existing rows become `skill`), `revisions.meta`, table `agent_models`; `current_skills` recreated with `kind` and `meta`.
  - v6 → v7: `client_versions`.
  - v7 → v8: `events` and `vault_meta`.
  - v8 → v9: `client_models` replaces `agent_models`; existing rows become priority-0 rows (Claude Code rows with provider `anthropic`, OpenCode rows with the model's `provider/` prefix, or unknown).
  - v9 → v10: `event_counts` and `event_totals`, backfilled from the events still kept, and the `events_count` trigger that maintains them.
  - v10 → v11: `vectors`, System 1's item vectors (written only by the daemon).
- Migrations run in one IMMEDIATE transaction with foreign keys switched off around it (a table rebuild needs that); the `PRAGMA foreign_key_check` violation count is taken before the steps run and must not be higher afterwards (violations already in the vault are left as they are).
- `PRAGMA application_id` is `SKV1`; a non-empty database with a different `application_id` is refused as foreign.
- A database with a newer schema version is refused, so once a vault has migrated to v11 an older binary can no longer open it; run `skillvolution backup PATH` before the first use of a new binary.
- When the schema is already current the vault opens without taking a write lock, so concurrent read-only opens don't serialize.
- `hook_state`/`devin_hook_state` rows older than 30 days are pruned; `events` rows older than 180 days are pruned at most once a day (`vault_meta`); `event_counts` and `event_totals` are never pruned.

## System 1

An optional second ranking, split in two crates. `skillvolution` (the client, `src/system1/`)
depends on `skillvolution-system1` with the `protocol` feature only: the messages and the
socket location, never the model code. The `skillvolution-system1` binary (features `daemon`
and `engine`, built on candle, CPU only) is a separate release artifact that `system1
install` downloads into `~/.skillvolution/system1/bin/`; both crates share one version.

- **Daemon.** One per user, on a local socket. It embeds items and the query with
  granite-embedding-97m-multilingual-r2, pinned by revision and file SHA-256 and verified
  before use, and returns a calibrated score. It lives while any MCP connection is open,
  plus 60 seconds, then exits. Query text is held in memory for the request only.
- **Vectors.** Item vectors live in the vault's `vectors` table, one row per text slot of
  each current revision, keyed by model and text version. The daemon is their only writer:
  a backfill (`system1/src/store.rs`) embeds the slots that have no row and deletes rows of
  other models, text versions or superseded revisions. A hello starts one in the
  background, and so does a score that finds a vector missing: that score answers
  `NotReady` and the client goes lexical (the MCP retries within its wait). The daemon
  never embeds while a client waits, and opens the vault only for a request or a backfill.
  `system1 install` runs `skillvolution-system1 backfill --vault PATH` once the model is in
  place.
- **Evaluation.** `skillvolution-eval system1` scores configuration A the same way: it
  imports `eval-data/items.json` into a temporary vault, fills it with the daemon's
  backfill and scores through `ModelScorer::score`. The vault is deleted afterwards.
- **MCP.** The server decides once, at start, whether System 1 is enabled (config
  `[system1] enabled` and the binary present). If so, `search_skills` and `search_agents`
  take a description of up to 2,000 characters and return the items with a calibrated score of 0.200 or
  more (each item scored as the better of its description-and-tags text and its body text) with `engine: "system1"`; otherwise they use the lexical ranking below with
  `engine: "lexical"`. Both wait on the daemon at most `search_wait_ms`.
- **Similarity.** `compare_candidate`, `publish_skill` and `publish_agent` (and the resemblance
  message of `skillvolution publish`) ask the daemon with `Request::Similar`: the candidate's
  `item_texts` (description and tags, start of the body) are embedded, never stored, and
  scored against the vault items given by id and version. An item's similarity is the mean of the
  cosine of the two slots; it counts as resembling at 0.859 (`SIMILAR_THRESHOLD`). The
  threshold was measured on 94 real skills rewritten in English and Spanish: on the half that
  did not choose it, 94 of 94 origins were found and on average 1.3 of the 93 other skills
  also passed. Known limit: the rewrites were written by a model that had read the original, so
  an independent rediscovery may score lower. Without System 1 (disabled, not running, failing)
  the comparison is lexical and carries no `similarity`.
- **Waits.** `[system1]` in `config.toml` may set `hello_wait_ms` (200), `hook_score_wait_ms`
  (3250: the measured worst case, a prompt at the 8 chunk cap, p99 on a Ryzen 7 7435HS,
  times 1.5) and `search_wait_ms` (2000) and `compare_wait_ms` (30000: `compare_candidate` and the publish check wait for a cold daemon, since a lexical answer there publishes duplicates), integers from 1 to 60000, read by `system1::Waits`.
  An invalid value disables System 1 (the callers go lexical) and `system1 status` and
  `doctor` name the key and file.
- **Hook.** `hook prompt` calls `suggest::system1_skills` first when System 1 is enabled: it
  connects without ever spawning the daemon, requires a ready model, sends the prompt (cut
  to 8 chunks of 512 tokens, 16,384 characters) with the ids and versions of the skills
  visible to the project, and takes every skill scoring 0.200 or more, with its score, no
  count cap, minus those the net-failure and net-not-applicable filters exclude. Any
  failure, a `NotReady`, or a wait longer than `hook_score_wait_ms` returns to the lexical
  path at once, never retrying. The daemon wait is at most `hello_wait_ms +
  hook_score_wait_ms`; the vault listing and the lexical fallback are extra. The `suggest`
  event records `engine` (`system1` or `lexical`).
- **Update.** `update` runs the new binary's `system1 install` when System 1 is
  installed, so client and daemon never differ in version.

## Search ranking

From `src/vault/search.rs`:

- FTS5 `bm25` column weights: **id 4.0, description 3.0, tags 2.0, content 1.0**. The raw `bm25` score is sign-inverted and clamped at zero so higher is better.
- Query: each word becomes a quoted prefix term (`"word"*`), OR-joined; words under 3 characters match whole words only (`go` never matches `google`). The porter tokenizer stems query terms like indexed text (`restarts` searches `restart*`, finding `restarting`). Since porter turns a final `y` into `i` (`deploy` → `deploi`) but keeps it inside longer words (`deployment` → `deploy`), a term ending in `y` also searches its stem without the `y`.
- Track record: the current version's net plus half of the immediately preceding
  published version's, so republishing a skill keeps part of what it earned instead of
  starting from zero (and a fix of a failing version starts half-demoted):

  ```text
  net = (helped - failed) + 0.5 * (prior_helped - prior_failed)
  ```

- Outcome multiplier applied to the text score:

  ```text
  1 + net / (ABS(net) + 2.0)
  ```

  The factor is in `(0, 2)`; `not_applicable` outcomes do not affect it.
- Ranked ordering: score after multiplier, then `net` descending, then `id` ascending.
- Empty query (full catalog, Cursor's session start): `net` descending, then `id` ascending.
- The `helped`/`failed`/`not_applicable` counts returned with each hit are the current
  version's only.
- Limits: `limit` 1–100, `offset` >= 0, query at most 512 UTF-8 bytes with no NUL.

## Publishing rules

Enforced in `src/vault/revisions.rs` (and `mcp/dispatch.rs` for tool-level checks):

- `id` and tags: lowercase ASCII letters/digits in hyphen-separated groups. `id` 1–64 bytes; at most 8 tags of 32 bytes each.
- `description` and `verdict_reason`: single line, at most 280 bytes.
- `content` must contain these headings, each on its own `## ` line, in this order (case-insensitive): `## When to use`, `## Procedure`, `## Pitfalls`, `## Verification`. Preamble and extra sections are allowed.
- Secret scanning over `description`, `content`, `evidence`, `verdict_reason` and outcome `note`: token prefixes (AWS/GitHub/OpenAI/Google/Slack/Stripe/GitLab/npm/Hugging Face/PyPI/OAuth shapes), full JWTs, quoted bearer tokens, PEM private-key blocks, credential URLs with passwords, Slack webhook URLs. Local-dev defaults like `root:secret@localhost` are allowed.
- Verdict: exactly `keep global` or `keep project` (compared trimmed/lowercased, stored verbatim); everything else is refused.
- Verdict/scope pairing: `keep project` requires `scope: project` and a project key; `keep global` requires global scope.
- `scope` is fixed per skill id at first publication.
- `expected_version` provides optimistic concurrency; stale versions are rejected.
- Replacing a proven version (more `helped` than `failed`) requires `replaces_proven: true`.
- Publication is immediate; there is no draft or approval stage.

## Outcomes

- Unique key: `(id, version, project, UTC day)`. A second report on the same day replaces the first — last write wins.
- `helped`/`failed` feed the search multiplier (current version plus half of the previous one) and the proven-version check (current version only).
- `not_applicable` never affects search ranking; it only keeps a skill out of prompt-time suggestions (see the prompt hook gate).
- `loads`: a successful MCP `get_skill` records `(id, version, project)` with `INSERT OR IGNORE` under a unique index on `(id, version, project, UTC day)`. Recording is best effort: a failure is logged to stderr and `get_skill` still returns the skill. `skillvolution outcomes` shows `loaded` (load pairs on the current version) and `unreported` (load pairs with no outcome report on that version from the same project and UTC day; a report made after midnight UTC counts against the next day). Loads are local telemetry: `export` leaves them out and `purge` deletes them.

## Concurrency

- SQLite WAL journal with a busy timeout, so readers and the occasional writer tolerate each other. `synchronous=NORMAL`: commits fsync only at WAL checkpoints, so a slow disk doesn't stall every writer; an OS crash or power loss can lose the last commits but never corrupts the vault.
- Mutations run in `IMMEDIATE` transactions.
- Flag-tracked hook state updates are atomic upserts on `devin_hook_state` keyed by session.

## Hooks

`src/hook/`. All hook entry points **fail open**: errors print
`skillvolution hook: <err>` to stderr and the process exits 0, so a broken
vault never stalls the agent.

Two tracking designs. In both, work is a file edit, **a successful `get_skill`**, or a delegation to a managed vault agent (Claude Code `Agent`/`Task`, OpenCode `task` (1.x) / `subagent` (2.x); not `sv-*`; the generated file must carry the skillvolution marker): whoever loaded a skill or delegated to an agent owes an outcome report, so those count like editing. Vault tools are matched by name suffix, since each client prefixes MCP tool names its own way.

- **Claude Code** — transcript scan. `Stop` reads the session transcript JSONL from the stored byte offset (`hook_state`). Work tools: `Edit`, `Write`, `MultiEdit`, `NotebookEdit` (Bash does not count), plus `get_skill`, plus a successful `Agent`/`Task` delegation whose `input.subagent_type` is a vault agent visible from the current project (unknown types, including the client's own agents, do not count; the subagent's own tool calls are not in this transcript). A review or load counts only when its tool result succeeds (`is_error` results don't). The hook blocks when the latest work (edit or successful load) is newer than the latest successful `publish_skill`/`publish_agent`/`report_skill_outcome`. Each transcript span is judged once; `stop_hook_active=true` prevents repeated blocking.
- **Flag-tracked clients** (Devin, Codex, Gemini, Cursor) — these do not count delegations to vault agents. `tool-use` sets `worked` on matching file-editing tools or `get_skill` and `reviewed` on vault review tools; `stop` emits the reminder if `worked` is set after `reviewed`. Work after a review re-arms the reminder; every judged stop consumes the span. `session-end` deletes the session state. Work tools per client: Devin `write`/`edit`/`apply_patch`/`notebook_edit`, Codex `apply_patch`, Gemini `write_file`/`replace`, Cursor `Write` (plus `get_skill` everywhere; each client's `PostToolUse` matcher includes its vault tools).

When the span holds successful delegations to managed vault agents after the last review, the Claude Code hook and the OpenCode plugin append a second line to the reminder, `Delegated vault agents to report: counter-agent v2, reviewer v1.` (ids deduplicated, versions from the generated file's marker), so the delegation is not mistaken for one of the client's own agents; the constant itself is unchanged. In OpenCode, tool calls of a child (subagent) session count toward the parent only when they are file edits: a child's own `get_skill` loads and `report_skill_outcome` calls are about its skills and never mark the parent reviewed. Project agent files are looked up under the plugin input's `worktree` (the repository root, where `agents add` writes), falling back to `directory`.

The reminder text is `STOP_REASON` in `hook/reminder.rs`: it asks for `report_skill_outcome` on every skill loaded with `get_skill` and every vault agent delegated to, then for any lesson meeting the criteria a fresh subagent following the `skill-evaluation` skill (`agent-evaluation` for an agent), then `publish_skill` (`publish_agent` for an agent). The OpenCode plugin's `REVIEW_REMINDER` must be identical (a test checks it).

`hook approve` (wired to PermissionRequest for Devin and Codex) emits
`{"decision":"approve","reason":"Skillvolution-managed tool"}` for
`run_subagent`, `read_subagent` and every `mcp__skillvolution__*` tool.

`session-start` prints a JSON payload: `hookSpecificOutput.additionalContext` for Claude Code,
Devin, Codex, Gemini, and OpenCode, `additional_context` for Cursor. The form follows
`--client`, with no configuration. Clients that get suggestions with each prompt (Claude Code,
OpenCode, Devin, Codex, Gemini) get the lean form: a note to use the vault (suggested skills
come with each request, otherwise run `search_skills`; follow `skill-acquisition` when the
know-how is missing) and the number of published skills visible to the project. It lists no
skills and no agents. A top-level session of a client with subagents (Claude Code, OpenCode)
also gets a line to run `search_agents` before delegating and `install_agent` for a match, and
the agent upkeep notices described under [Agents](#agents) (updated agent files, with a restart
note when needed, and updates held for `agents sync`). A subagent session gets neither. Cursor
has no per-prompt suggestions, so it gets the full form: the same header plus up to 30 visible
skills by track record. The `session_start` event records `lean`.

### Prompt hook

`hook prompt` is prompt-time retrieval: SessionStart runs before the task is known, so
the session start alone rarely surfaces the right skill. The hook reads the payload's `prompt`
field and runs, in `hook/suggest.rs`:

0. **System 1** — when enabled (see [System 1](#system-1)), the hook first asks the running
   daemon; every skill at 0.200 or more is the result, with its score, then jump to step 7.
   Not installed, disabled, not running, not ready, a failed or late answer: steps 1 to 6.
1. **Keywords** — split on non-alphanumerics, lowercase and fold Latin diacritics (the
   same folding FTS5's `remove_diacritics 2` does), then drop tokens shorter than 3
   characters (except 2-letter tech terms such as `ci`, `go`, `js`, `ui`, `db` that are
   whole vault terms, matched as whole words only) or longer than 30 bytes (hashes, paths),
   vault filler, and repeats. First-seen order, capped at 16 keywords. Filler and
   language come from `VocabStats` (`Vault::vocab_stats`: for each term, how many skills
   contain it, from the FTS5 vocabulary of the index), not from word lists: a word in at
   least `STOP_FRACTION` (0.6) of the skills is dropped ("use" and "when" start every
   description); a prompt where fewer than `LANGUAGE_FRACTION` (0.7) of its words of 3+
   characters are vault terms is in another language and has no keywords (FTS would
   prefix-match its words to unrelated English: "para" → "parallel"). The fractions were
   chosen on the calibration set; they apply from `MIN_STATS_SKILLS` (10) skills up. In a
   vault of 3 to 9 skills a word every skill contains is dropped; below 3 nothing is. The
   statistics count the whole index (deprecated and other projects' skills included).
2. **Minimum** — fewer than 2 keywords means no search and no output (no `suggest` event
   either: `searched` is false, as for a prompt in another language).
3. **Search** — the keywords go through the normal `search` (project-scoped, outcome
   ranked), reading pages of 100 hits until one scores below the cutoff.
4. **Cutoff** — a hit scoring below half the top hit's ranked score is dropped: it matched
   a word or two where the top hit matched the gist, and such hits are what crowded
   suggestions with same-domain skills. The score rides along on `SkillMetadata`
   (`#[serde(skip)]`, never serialized).
5. **Gate** — bm25 depends on the whole corpus, so a hit is re-checked against its own
   metadata: at least 2 distinct non-generic keywords must match its id, tags, or
   description, in at least 2 different *places*. A place is the whole id, one whole
   tag, or one distinct whitespace-separated description token, deduplicated, so
   "docker compose" matching only the tag `docker-compose` (or a hyphenated id, or
   `ipfs-http-client` in a tag and the description) counts once. Prompt words match as
   FTS does (a prefix, or the whole word under 3 characters); two forms of one word
   (equal up to a plural or -ing/-ed ending, or one a 5+ character prefix of the other:
   "deploy deployment") are one keyword. A word in at least `GENERIC_FRACTION` (0.25) of
   the skills ("fix", "test") still goes to search but never counts: it says nothing about
   which procedure applies. A body-only match fails.
6. **Unfit skills** — a skill whose current version has net failures (`failed - helped`)
   of 2 or more, or net not-applicable reports (`not_applicable - helped`) of 2 or more
   (its description triggers on tasks it doesn't fit), is never suggested, whichever
   engine ranked it. Both use the current version's counts only, so a republished version
   gets a fresh chance; an explicit `search_skills` still finds the skill. There is no
   cap on how many skills are suggested: the model picks.
7. **Output** — `Skillvolution: vault skills matching this request:` followed by one
   `- id vN: description [helped H, failed F]` line per skill (`- id vN (score S): …` from
   System 1) and an instruction to call `get_skill` for the best match, say in one line
   which skill is applied (or that none fits), and call `report_skill_outcome` afterwards.
   Printed as `hookSpecificOutput.additionalContext` with the client's event name
   (`UserPromptSubmit` for Claude Code, Codex, and Devin; `BeforeAgent` for Gemini CLI).
   When nothing is relevant nothing is printed, so the client adds nothing. The `suggest`
   event records `engine` (`system1` or `lexical`), ids, versions and scores, never the
   prompt.

There is no Spanish to English translation: without System 1, a prompt in a language
other than the vault's gets no lexical suggestion (the model searches in English).

Cursor is not wired: its `beforeSubmitPrompt` can only allow or block the prompt, with
no field that adds context, so `hook prompt --client cursor` fails (stderr, exit 0,
like every hook). OpenCode has no hook config; its plugin calls `hook prompt` from the
`chat.message` hook for each top-level user message (as `--client opencode`) and appends
the result to that turn's system prompt. Devin's `UserPromptSubmit` payload follows its docs but is
unverified against a live session.

## MCP tool changes for accountability

`get_skill` results carry a `next` field instructing the agent to apply the procedure
only as far as it fits, verify it with the Verification section, and call
`report_skill_outcome` with the loaded id and version. The tool descriptions and the
`initialize` instructions mention per-request suggestions, the one-line "which skill I
am applying" statement, the `skill-acquisition` skill, and that publication requires a
fresh subagent following `skill-evaluation` (`agent-evaluation` for `publish_agent`).

## Managed skills

`setup` installs every entry of `SKILLS` (`setup/mod.rs`) per client at
`<skills dir>/<name>/SKILL.md`:

| Skill | Purpose |
|---|---|
| `evolution` (v16) | The vault loop: search and apply, report outcomes, reflect, dispatch the evaluator, publish |
| `skill-evaluation` | The evaluator subagent's rubric: hard gates, 16-point rubric (keep at 11+), verdict format `publish_skill` expects |
| `skill-acquisition` | What an agent follows on noticing it lacks know-how: vault first, then local and authoritative sources, a small experiment, stop-loss, capture |
| `agent-evaluation` | The evaluator's rubric for a vault agent: hard gates (bounded role, no delegation, verifiable output contract, listed skills exist, verified, safe), 16-point rubric (keep at 11+), verdict format `publish_agent` expects |

Each file starts with the frontmatter `name` and carries its own marker
`<!-- skillvolution-managed:<name>:vN -->`. The marker decides ownership per file: setup
overwrites a file with its marker (any version), refuses to write over a file at that
path without it (an `unowned` conflict), and `--remove` deletes only marked files,
skipping a user's own file with a note, then removes each skill directory that ended up
empty. `doctor` compares each installed marker version with the binary's. The
AGENTS.md block and the Cursor rule tell the agent to use `skill-acquisition` and to
have the evaluator follow `skill-evaluation`.

## Agents

Subagent definitions live in the same vault as skills (`skills.kind = 'agent'`, metadata in
`revisions.meta`) and share versioning, scope, outcomes and export/import. They are excluded from
`search_skills`, the full SessionStart catalog (Cursor) and prompt suggestions (`search()` is
skills only; `search_kind` selects by kind). They have their own surface: `list --kind agent` on the
CLI and the MCP tools `search_agents`, `install_agent`, `list_models` and `publish_agent`
(`mcp_agents.rs`; none returns an agent's body, and `get_skill` refuses an agent id). The MCP
server learns the client it serves from `serve --client`, which setup writes into every MCP
entry; without it (an entry from before v0.7.0, which `doctor --fix` corrects) `install_agent`
writes for every configured client with agents and `list_models` needs a `client` argument.

**Format.** `AGENT.md` = frontmatter (`name`, `description`, `tier`, optional `role`, `effort`,
`tools`, `skills`, `tags`, `scope`) + body. `role: primary` is rejected (not supported yet).
`tools` is an allowlist over `read, edit, shell, web, mcp` (omitted = all; `read` always allowed);
`skills` requires `mcp`. The body needs `## Output contract`; `## Role`, `## Procedure`,
`## Output contract`, `## Limits` keep that order when present. Agent ids starting
with `sv-` are reserved (they named the built-in agents, now retired: `agents sync` and the
session start delete their leftover managed files), as are the client/managed names `general-purpose`,
`statusline-setup`, `claude-code-guide`, `explore`, `plan`, `build`, `general`, `compaction`, `title`,
`summary`, `evolution`, `skill-evaluation`, `skill-acquisition`, `agent-evaluation` (`reserved_agent_id`; skills may use
them). Checked on publish, on `import`, and in `agents add/sync`. Publishing an agent also requires
every id in `skills` to be a published skill visible from the agent's scope; `import` does not
check this, and `agents add/sync` and `doctor` warn about skills that are gone. `purge` refuses a
skill listed by a current agent revision unless `--force`. A skill id cannot be reused as an agent or the reverse.

**Tiers.** `high|mid|low` abstract the model. Claude Code defaults: high -> `opus`/`high`,
mid -> `sonnet`/`medium`, low -> `haiku`/`low`. OpenCode has no default (the file inherits the
client's model, with a warning). `client_models` (not exported) holds the user's models per client
and tier as a ranked list (`agents models add/remove/enable/disable`, plus the single-model
`set`/`unset`): generation uses the enabled row with the lowest priority, else the default. A row's
provider can be unknown (a bare OpenCode model); such a model is listed but cannot be passed per
call. `list_models` returns these rows with how each can be passed when delegating, from the
client's version caps: OpenCode 2.x takes `provider/model` per call, 1.x and non-alias Claude Code
models need the agent reinstalled with `install_agent`.

**Generation** (`agents add`/`sync`), one file per agent and configured client:
- Claude Code (`.claude/agents/<id>.md`, global `$CLAUDE_CONFIG_DIR/agents`): frontmatter `name`,
  `description`, `model`, `effort`, `disallowedTools` built from the denied abstract tools
  (edit -> `Edit, Write, NotebookEdit, MultiEdit`; shell -> `Bash, PowerShell, Monitor`; web -> `WebFetch, WebSearch`; mcp -> `mcp__*`; every file also denies `Agent, Task`, so no generated agent delegates).
- OpenCode (`.opencode/agents/<id>.md`, global `~/.config/opencode/agents`): `description`,
  `mode: subagent`, `model`, and a `permission` block with `deny` for edit, bash, webfetch and
  websearch, plus `task: deny` always (no generated agent delegates). MCP tools can only be denied per server
  (`<server>_*`), which we do not write, so a denied `mcp` is not enforced (warning);
  effort is not written (warning).
- The body is the content plus a line telling the agent to load its `skills` with `get_skill` at the pinned versions (`id vN (#hash)`, resolved when the file is rendered; the hash is a content digest for change detection, and skills not available from the agent's scope are left out, along with the report line when none remains), and a second line asking it to call `report_skill_outcome` for each before returning (`import` strips both).

**Ownership.** The first line after the frontmatter is
`<!-- skillvolution-managed:agent:<id>:v<N>:<hash8>[:model=<model>] -->`, hash = FNV-1a 32 of the
file without marker lines (BOM and line endings normalized); the optional pin is the model
`install_agent` was given, which `sync` keeps while the tier has it enabled
(`agents::expected_plan`). Id must equal the file stem; anything else is
foreign. States: missing, foreign (never overwritten), edited (hash mismatch: skipped by
`add`/`remove`/`sync`, `doctor` warns), managed. Writes go through `setup::write_all`
(atomic, rollback). `sync` is a dry run unless `--apply`, flags widened tools and changed prompts
on shell-capable agents. `agents import` converts Claude Code agent files back into canonical
`AGENT.md` for `publish`.

**Kept out of git.** Every file written inside a project (`agents add`, `install_agent`, `sync
--apply`, a session-start refresh) also gets an anchored line (`/.claude/agents/<id>.md`) in a
`# skillvolution:start` / `# skillvolution:end` block of the repository's `.git/info/exclude`
(`git_exclude.rs`; the common git directory, so worktrees share it; `.gitignore` is never touched;
skipped with a note outside a git repository). Removing the file takes its line back out, unless
another worktree still has the file. Per-user files never touch an exclude file. This applies to
the CLI as well as the MCP tools, which changed `agents add/remove/sync` in v0.7.0.

**Publishing.** `publish_agent` (MCP) publishes an `AGENT.md` after an evaluator subagent
following `agent-evaluation` has judged it, like `publish_skill`. `tools` is required, and an
agent that grants delegation is refused, so a published agent cannot spawn others; the CLI
`publish` is the user's own path and keeps its rules. A refused publish (either tool) is recorded
as a `publish_rejected` event, and `publish_agent` counts as a review for the hooks and the
OpenCode plugin.

**At session start** (`agent_session.rs`; Claude Code and OpenCode, top-level sessions only, every
step best effort and never failing the hook):
1. Managed files that are behind the vault (a new version, model, pinned skills or rendering) are
   rewritten with the same expected render `sync` uses, so a model pinned by `install_agent`
   survives. Edited and foreign files are never touched, and neither is a new version that
   `sync` flags as a tier change, added skills or widened tools (or whose installed revision
   is gone): session start reports it as `<id> vN available (needs review)`, pointing at
   `skillvolution agents sync`. Session start also notes the refresh, and a restart for clients that
   cannot hot-reload (OpenCode 1.x).
2. Project copies of agents that were already promoted are retired when they are managed, unedited
   and the per-user copy exists.
3. At most once a UTC day (`vault_meta`), global-scope agents that pass the promotion thresholds
   are installed per user for every client set up per user (event `agent_promote`). An agent must
   have been delegated to after its install in at least 75% of the active projects (any event
   still kept), in more than 5 projects, with a mean of 3 delegations per using project. There is
   no time window of its own: the evaluation reads every event kept (180 days). `agents promotion`
   shows and overrides these. Project-scope agents never promote. `doctor` lists the candidates and promotes them only with `--fix`.
4. The session-start note for a top-level session asks the agent to run `search_agents` before
   delegating and to install a match with `install_agent`. It lists no agents, installed or vault.

Not supported: `role: primary`, Codex/Cursor/Hermes/Antigravity targets (Cursor only reads
`.claude/agents/`).

## Telemetry

The `events` table records, locally, what the vault was used for: `session_start`, `suggest`,
`search`, `load`, `outcome`, `publish`/`publish_rejected`, `delegation`, `review_reminder`,
`compare`, `mcp_error`, `hook_error`, `agent_install`/`agent_update`/`agent_remove`/`agent_promote`. Each row
carries the client and its stored version, the project key, the session when the client gives
one, a subject (a skill or agent id) and a small JSON `data`. Never stored: prompt text,
transcripts, file contents or absolute paths; search events hold only the result count, the engine and the ids found, never the query. OpenCode's delegations and fired reminders come from its plugin, through
`hook delegation` and `hook reminder`. Recording never fails the operation that triggered it. The table is never exported and
nothing is sent anywhere. Every insert also adds to its row in `event_counts` (per day) and
`event_totals` (all time; see [Schema](#schema)), which are never pruned: lifetime figures do not depend on the 180-day event
retention. Access: `skillvolution telemetry summary|events|history` and the read-only MCP
tool `usage_report`, which the `evolution` skill tells agents to use for questions about vault use.

## Client versions

Each client's spec lists version ranges with capabilities (`clients/version.rs`): for example
OpenCode 1.x versus 2.x differ in the delegation tool and field, how the plugin is exported,
per-call models and hot reload. `<cli> --version` runs only in `setup` and `doctor` (3 second
limit); the result is stored in `client_versions` and everything else (hooks, `list_models`,
`install_agent`) reads the stored value, defaulting to the latest known range when nothing is
stored. `doctor` warns when the version moved to another range since setup (a change within a range
is only recorded by `--fix`), when it is newer than the last one tested in the newest range, and
when a CLI on `PATH` gives no readable version.

## Setup design

- `ClientKind`: `ClaudeCode`, `OpenCode`, `Devin`, `Codex`, `Gemini`, `Cursor`. `--client` also accepts `all` and `both` (Claude Code + OpenCode).
- `Scope`: global (per-user config directories) or `--project` (files inside the project directory).
- Each client module produces a list of `FileChange`s and `removals`; the applier writes files atomically with rollback on failure.
- Backups: overwritten user files get `.skillvolution.bak` rotation (up to three). Fully managed files get none.
- Ownership markers decide what `setup --remove` may delete: it removes only Skillvolution-owned entries and preserves user keys and values (global install merges and preserves user keys like `env` and `enabled`; project install replaces the MCP server entry whole as a security measure; surgical removal on uninstall).
- Global setup detects clients by executable on `PATH` or an existing config dir; non-detected clients are skipped. Prompts default to yes; `SKILLVOLUTION_NO_INPUT` (non-empty) or no TTY configures every detected client.
- Project setup defaults to all clients and derives the project key from the directory name (`setup --project-key` overrides).
- `setup --dry-run` prints unified diffs and writes nothing.
- A vault on a network filesystem triggers an advisory warning (SQLite WAL should live on local storage); setup proceeds.

## Transfer

- `publish PATH`, `search`, `list`, `get` — the human counterparts of `publish_skill`, `search_skills` and `get_skill`. `publish` preflights the SKILL.md (`vault::skill_problems`, built on `section_problems`), then calls `propose` with the user as evaluator (`keep global`/`keep project`, `expected_version` = current version, `replaces_proven` with `--replace`). `get` prints a round-trippable SKILL.md and records no outcome.
- `purge ID [--version N]` — permanently deletes a skill or one revision plus its outcomes, loads and usage telemetry (the `events`, `event_counts` and `event_totals` rows whose `subject` is the id: all versions for a full purge, only version N for `--version N`; versionless rows go with a full purge; events that only mention the id in their JSON `data`, such as `suggest` lists, age out with the 180-day retention) in an `IMMEDIATE` transaction with `secure_delete` on. Deletes the row(s) immediately, then compacts the file (secure_delete, VACUUM, WAL checkpoint) so purged content doesn't linger on disk. Compaction can't complete while another connection (an AI client's MCP server) holds the vault open; then it prints a warning and the content may linger until a later purge compacts it.
- `export [-o FILE]` — dumps all skills (agents carry `kind` and revision `meta`; `client_models` is not exported), revisions and outcomes as JSON, format `skillvolution-export` version 1 (version 2 when the export contains any agent, so older binaries refuse it; skill-only exports stay version 1). Loads, events, client versions, models and hook state are per-machine data and are not exported (so `import` never brings any).
- `import FILE` — merges an export (version 1 or 2): identical revisions are skipped, same-id/version content conflicts are errors, outcomes insert-or-skip on the uniqueness key, `draft`/`rejected` revisions from pre-v5 exports are stored as `superseded` (same note prefix as the v5 migration), and aborts if a revision's or outcome's id differs from the skill it is listed under.
- `backup PATH` — `VACUUM INTO` a path that must not exist; creates parent directories.

## Doctor

`skillvolution doctor` is read-only. Managed agent files get warn-only checks (edited, outdated, missing from the vault, no model for the tier), each client gets a version check, and agents that pass the promotion thresholds are listed as candidates. It opens the vault read-only (schema
version, `PRAGMA quick_check`, FTS orphan check, stats) and diffs each
detected client's files against what `setup` would write — stale skill
versions (each managed skill checked separately), missing configured binaries, Claude MCP registration status, and
legacy installs. `--json` emits the same checks as data; the command exits
non-zero on failures. `--fix` attaches a repair to each fixable check, applies
them (schema migration via `Vault::open`, `Vault::rebuild_search_index`, global
setup re-applied per configured client through `write_all`, Claude MCP
re-registration, adding `--client` to an MCP entry without it, recording a changed client version, promoting candidate agents), then re-runs every check; see [cli.md](cli.md#doctor).

## Relocate

`skillvolution relocate PATH` moves the vault:

1. Validates every global client config it would repoint first (a config that can't be read aborts with nothing written).
2. Prints a `NOTE: close running AI client sessions: …` warning.
3. Copies the database via the same `VACUUM INTO` path as `backup`.
4. Verifies the copy (integrity and contents) before touching clients.
5. Writes repointed configs for global clients that referenced the old path (re-registering Claude Code's MCP server); project-level installs are left untouched.
6. Best-effort WAL checkpoint.
7. Renames the old database to `<name>.relocated.bak` and any `-wal`/`-shm` sidecars to `.relocated.bak-wal`/`.relocated.bak-shm` (nothing is deleted).
8. Prints a `SKILLVOLUTION_DB=<new>` hint when the CLI's default vault was relocated. Path matching handles both the displayable path and escaped variants (Windows canonical paths with doubled backslashes).

## Project key

`src/project.rs`: at runtime the key is the enclosing git repository's
directory name — ASCII alphanumerics lowercased, runs of anything else
collapsed to one hyphen, trimmed, capped at 64 bytes. Submodules key on
their own folder name; worktrees resolve to the main repository name.
`setup --project DIR` instead defaults the key from `DIR` itself, which can
differ when `DIR` is a subdirectory of a larger repo.
