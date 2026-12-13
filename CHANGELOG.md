# Changelog

All notable changes to this project are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com), except that
each version heading is `## [vX.Y.Z]` with the date on the next line: the
release tooling uses the heading as the GitHub release title.

## [Unreleased]

## [v0.8.1]

_2026-12-13_

### Added

- Global `skillvolution setup`, and so the installers, now offers System 1 when it is not installed: a `[Y/n]` question on a terminal (default yes), or an install without a terminal or under `SKILLVOLUTION_NO_INPUT`. `SKILLVOLUTION_SYSTEM1=0` skips it and `=1` installs it without asking. A failed install only warns, and an installed System 1 (enabled or not) is left alone.

### Changed

- A vault agent's tier is now its minimum model level (`high` above `mid` above `low`), not a fixed one: the file still gets the tier's best enabled model, but a single delegation may pass the model of the tier or of a higher one when the task justifies the cost. The tier records the cheapest level that does the job well, so one hard task does not raise it. `evolution` v22 tells the delegating agent so, and `list_models`' description says it too. `install_agent` accepts a model of the agent's tier or a higher one and refuses a lower one, and `agents sync` keeps such a pin. `agent-evaluation` v4 tells the evaluator not to raise an agent's tier for one demanding case.

### Fixed

- The documentation caught up with v0.8.0. The vault now defaults to `~/.skillvolution/skills.db` and `config.toml`'s `vault` (the guide, integrations and cli docs still gave the old platform paths, and so did the `--db` help). Shell edits count as work, so the documented `tool-use` matchers now include the shell tool. Also fixed: the schema and `evolution` versions, the `compared_with` publish check, the `update` backup, the Claude Code Stop hook's `--project`, `hook session-start --subagent`, System 1's `score`/`engine` in the search tools, the removed built-in agents and `BUILTIN_VERSION` rule, and CONTRIBUTING's CI commands, release steps and test table.

## [v0.8.0]

_2026-12-13_

### Added

- System 1, an optional local semantic ranking for `search_skills` and `search_agents`: `skillvolution system1 install | remove | enable | disable | status`. Searches take a work description of up to 2,000 characters and return items with a calibrated `score` and `engine` (`system1` or `lexical`). It needs the new `skillvolution-system1` release artifact and a model download of a few hundred MB, and uses about 0.5 GB of RAM while the daemon runs. Documented in the guide.
- Releases now ship `skillvolution-system1-<target>` archives (with `.sha256`) for every target, versioned in lockstep with `skillvolution`; `scripts/release.sh` bumps both.
- `skillvolution update` also updates System 1 when it is installed, and keeps it disabled if it was.
- System 1 keeps each item's vectors in the vault (`vectors` table, written only by the daemon). `skillvolution system1 install` fills them, `skillvolution-system1 backfill --vault PATH` refills them, and the daemon completes missing ones in the background. Nothing from queries or prompts is stored.
- `[system1]` keys `hello_wait_ms` (200), `hook_score_wait_ms` (3250), `search_wait_ms` (2000) and `compare_wait_ms` (30000: `compare_candidate` and the publish check wait that long for a cold daemon to load its model before falling back to the keyword match) in `~/.skillvolution/config.toml`: how long the MCP server and the publish check wait for the daemon, in milliseconds (1 to 60000). An invalid value only turns System 1 off; `system1 status` and `doctor` name the key and file. `hook_score_wait_ms` no longer concerns the per-prompt hook (see Changed).
- MCP tool `compare_candidate` (read-only; ten tools in all): lists the vault entries that resemble a candidate skill or agent, by System 1's similarity (mean of the cosine of description and tags and of the start of the body, threshold 0.859, measured on 94 real skills rewritten in English and Spanish; the rewrites were written by a model that had read the original, so an independent rediscovery may score lower) or lexically when System 1 is unavailable. With `bodies` it returns those skills' full text and `missing`, the commands and code the candidate lacks. It records no load. The daemon answers it with the new `similar` request, which embeds the candidate without storing it.
- `publish_skill` and `publish_agent` take `compared_with`: a new id is refused when its best match in the vault, as System 1 finds it, is not listed (never enforced when System 1 is off or fails: the keyword match is not a judgement of resemblance). `skillvolution publish` prints what a new entry resembles to stderr and never refuses for it.
- A `compare` telemetry event: engine, kind and matched ids, nothing about the candidate. OpenCode setup grants the tenth tool.

### Changed

- The review reminder also counts edits made through a shell: a call to the client's shell tool (Claude Code `Bash`/`PowerShell`, Codex `Bash`, Devin `exec`, Gemini `run_shell_command`, Cursor `Shell`, OpenCode `bash`) whose command writes files (`sed -i`, a redirection to a file, `rm`/`mv`/`cp`/`tee`/`patch`, `git apply`/`commit`/`checkout`…) is work, like an edit tool call. Found in an end-to-end run: an agent that fixed a silent bug with `sed -i` was never asked to evaluate the lesson. Setup's tool-use matchers for Devin, Codex, Gemini and Cursor now include the shell tool, so `doctor --fix` rewrites them.
- When there is nothing to report or evaluate, the review reminder (and `evolution` v21's Reflect step) now asks the agent for an empty reply, instead of a one-line "nothing to report" that, in `claude -p`, replaced the answer as the final result.
- Claude Code 2.1.346 is the last tested version (end-to-end run from an empty vault: install, search, publish, improve, discard), so `doctor` no longer calls it unverified.
- `doctor` warns when Claude Code is configured but the `claude` CLI is not on PATH, so the MCP registration cannot be checked (it used to report Claude Code as up to date).

- Search events no longer store the query, with or without System 1 (earlier builds stored a scrubbed copy when System 1 was off). `telemetry summary` and `usage_report` lose `searches_without_results` (the top queries that found nothing); the counts `searches` and `searches_empty` stay. Opening a vault strips `query` from the events already stored.
- The evaluator skills (`skill-evaluation` v4, `agent-evaluation` v3) start from `compare_candidate` and ask whether following the existing skill would have prevented the problem: a duplicate is discarded, an improvement is a merged replacement of that skill (its `missing` restored), anything else is judged on the gates. Their verdict has a third line (`new`, `improves <id>`, `duplicate <id>` or `not worth keeping`) and keep verdicts carry `compared_with`. `evolution` (v21) no longer hunts for duplicates or sends a closest-skill block, and passes `compared_with` on. The evaluator keeps a lesson when in doubt, and judges `non-obvious` by how hard the problem was to see, not by how simple the fix looks.
- `evolution`, `skill-acquisition` and the session-start text no longer ask for 2-5 English keywords unconditionally: the query is written as the search tool asks, a work description with System 1 and keywords otherwise, always in English even if the user writes another language (the tool descriptions, `evolution` v21 and `skill-acquisition` v4 say so).
- The per-prompt hook (`hook prompt`) is now a fixed reminder and never reads the prompt: it drains stdin, ignores it and prints the same text on every prompt, "Skillvolution: if this task is not trivial, first call search_skills (query in English, as the tool asks) and get_skill any clear match; before delegating to a subagent, call search_agents." It no longer suggests skills, reads the vault, calls System 1 or records a `suggest` event, so nothing from a prompt is processed or stored. Why: measured on 48 tasks with 3 variants, the fixed reminder made the agent search on 47 and load the right skill on 28 of 32, where the prompt-matching hook searched on 17 and loaded it on 26 of 32: when the hook suggested wrong skills the agent stopped searching. The OpenCode plugin injects the same text itself and no longer calls the binary per message. Old `suggest` rows stay readable in `telemetry`. The `[system1]` key `hook_score_wait_ms` is still accepted so old configs load, but only bounds the scoring of the publish check now. The session-start text, the MCP instructions and tool descriptions, and `evolution` (v21) no longer promise per-request suggestions.
- The System 1 protocol changed (it sends item ids and versions, not texts): the daemon and the `skillvolution` binary must be the same release. `skillvolution update` and `system1 install` keep them in step.
- The vault schema is one version newer (the `vectors` table); an older binary refuses a vault migrated by this one.
- The vault now defaults to `~/.skillvolution/skills.db`. An existing vault stays where it is: its path is recorded once as `vault` in `~/.skillvolution/config.toml`.
- `relocate` and global `setup` keep `vault` in `~/.skillvolution/config.toml` in step with the vault the CLI uses, so commands without `--db` follow it.

### Removed

- The hook's hand-kept lists (the English and Spanish stop words, the generic words and the Spanish to English dictionary, `synonyms.rs`) and the prompt-matching path of the hook. The keyword filters of the lexical fallback of `search_skills` and `compare_candidate` now come from frequency statistics of the vault's own vocabulary.
- System 1's vector cache file under `~/.skillvolution/system1/cache/` (and the text hashes and text transfer it needed); the daemon deletes the old directory when it starts.
- The built-in `sv-high`, `sv-mid` and `sv-low` agents compiled into the binary. A tier is now only
  the field of a vault agent that picks its model; generic delegation uses the client's own
  agents. `search_agents` lists vault agents only, `skillvolution get sv-mid` fails like any
  unknown id, and `sv-` stays reserved for vault ids. `agents sync` (dry run reports,
  `--apply` removes) and the session start delete the managed copies older versions left in
  `.claude/agents/` and `.opencode/agents/`; a copy edited by hand is left in place, and
  `doctor` warns about it. New `delegation` events record a non-vault agent as `other`, never
  `builtin`.

### Fixed

- `scripts/release.sh` pushes `refs/heads/main` and `refs/tags/vX.Y.Z` by full name. A branch
  named like the tag made the bare `git push origin vX.Y.Z` fail with "src refspec matches more
  than one", after `main` had already been pushed.

## [v0.7.3]

_2026-11-30_

### Added

- Lifetime telemetry: permanent totals of every event, per day (`event_counts`) and over all
  time with the first and last time (`event_totals`), schema v10. A trigger keeps both in the
  same transaction as each event and they are never pruned, so usage since a skill or agent was
  created survives the 180-day event retention. The migration backfills them from the events
  still kept. Counts and ids only, never exported. Event subjects are cut to 64 characters,
  and `purge` removes the id's events and totals with it (all versions, or only the purged
  one), so an id published again later starts from zero.
- `skillvolution telemetry history [ID] [--json]`: lifetime totals over every project, or one
  skill or agent's creation and version dates, uses (also per version), projects, recorded events, uses by client
  and outcomes. ID can also be a built-in client agent such as `Explore`. The MCP
  `usage_report` tool takes `history` and `id` for the same.

### Changed

- Agent promotion has no time window any more: `--window` is gone from `agents promotion`, and
  the share, project and delegation thresholds are evaluated over every event the vault keeps
  (180 days). A `promotion_window_days` value stored by an older binary is ignored.
- Schema v10: run `skillvolution backup PATH` before the first use; older binaries cannot open
  a migrated vault.
- The evaluator is stricter about `keep global` (#9). `skill-evaluation` v2: global is only for
  the behavior of a general-purpose tool, language, library, build system or OS, or a technique
  that doesn't depend on a domain. A lesson about one third-party API, exchange, blockchain
  program, registry or business domain is `keep project`, even when it is platform behavior.
  Step 5 gives real examples of each. The `evolution` skill is v16, with the same rule in its
  fallback evaluator prompt. Rerun `setup` to refresh installed copies (`doctor` warns while they are out of date).
- Internal: the largest source files are split into modules with no change in behavior (#11):
  `src/hook/`, `src/doctor/`, `src/mcp/`, `src/vault/transfer/`, and `src/vault/{schema,validate}.rs`
  out of `src/vault/mod.rs`. `docs/architecture.md`'s module map follows.
- Docs: "Several machines" in `docs/guide.md` (and a line in the README) shares a vault between
  machines through `export`/`import` in a git repository or a synced folder. The live `skills.db`
  stays on each machine's local disk, because SQLite can't be shared safely as a synced or network file.

### Fixed

- Piping output into a reader that closes early (`skillvolution list | head -1`) no longer
  panics with "failed printing to stdout: Broken pipe"; the process ends quietly, as unix tools
  do.
- `doctor` no longer warns that Claude Code's MCP registration is missing when Claude Code is
  installed but not configured, for example after `setup --remove`.

## [v0.7.2]

_2026-11-29_

### Added

- `scripts/release.sh X.Y.Z`: one command for a release. It checks for a clean, up-to-date
  `main`, bumps `Cargo.toml`/`Cargo.lock`, turns this section into the version heading,
  checks the release title with `dist manifest`, commits, creates an annotated tag, and
  pushes. See CONTRIBUTING.md.
- `docs/guide.md`: the user guide (install options, setup, subagents, manual publishing,
  curation, doctor, upgrading, uninstall, safety, FAQ).

### Changed

- `hook session-start` is lean for clients that get suggestions with each prompt (Claude Code,
  OpenCode, Devin CLI, Codex CLI, Gemini CLI): a short note to use the vault, the number of
  skills visible to the project, and for Claude Code and OpenCode top-level sessions a pointer
  to `search_agents` and `install_agent`. It still prints the agent upkeep notices. The full
  catalog of up to 30 skills stays for Cursor, its only trigger. The agents list is gone from
  the catalog, and `doctor` no longer estimates the catalog's token size. The `evolution`
  skill is v15 (step 1 scans the session catalog "if the session has one"). The
  `session_start` event records `lean: true|false`. On a 94-skill vault the session start
  drops from about 9 KB to about 0.6 KB of context.
- The README is shorter: overview, quick start, supported clients, and the CLI table. Its
  reference sections moved unchanged to `docs/guide.md`, and the MCP tools table to
  `docs/cli.md`. The install boxes hold only the command.
- CI runs on every branch push, not only on `main`, and checks the OpenCode plugin with
  Node 26 (`actions/setup-node` v7).

## [v0.7.1]

_2026-11-28_

`skillvolution update` replaces rerunning the installer and `setup` by hand. This release
still has to be installed the old way once (rerun the install command); later releases
then install with `skillvolution update`.

### Added

- `skillvolution update [--check] [--version X.Y.Z] [--no-setup]`: backs up the vault to
  `<db>.before-vX.Y.Z.bak`, installs the latest release (or `--version`, never an older one)
  through the release's cargo-dist installer, which verifies the archive, then runs the new
  binary's `doctor --fix` to migrate the vault and refresh every configured client. It works
  for copies installed with `install.sh` / `install.ps1` (it reads their install receipt);
  `GITHUB_TOKEN` is used when set.

### Changed

- CI builds the two musl targets the release ships, so a C dependency that fails under
  musl-gcc is caught before a tag.
- The release binary is about twice as large (the updater brings an HTTP client with TLS).

### Documentation

- README brought up to date with v0.7.0: the session-start agent upkeep (catalog block,
  refreshes held for review, daily promotion and its default thresholds), agent files kept
  out of git through `.git/info/exclude`, the `install_agent` model pin, the version example,
  and a note that OpenCode plugin files from Skillvolution v0.6.0 or earlier load only in
  OpenCode 1.x (the current plugin loads in 1.x and 2.x).

## [v0.7.0]

_2026-11-27_

Agents over MCP, a client registry with per-version capabilities, and local usage telemetry.
The vault migrates from schema v6 to v9 on first use: run `skillvolution backup <path>` before
upgrading (an older binary can't open it afterwards). Then rerun `skillvolution setup` (or
`skillvolution doctor --fix`): existing MCP entries need the new `--client` argument for the
agent tools, and the `evolution` v14 skill and the new `agent-evaluation` skill are installed.
Until then, an OpenCode plugin from an earlier release calls the hooks without
`--client opencode`: its catalog gets Claude Code's agents block and its events are recorded
as Claude Code's.

### Added

- MCP tools `search_agents`, `install_agent`, `list_models` and `publish_agent`, and
  `usage_report` (nine tools in all). None returns an agent's body. `install_agent` runs the
  same code as `agents add` and can pin a model, which the file's marker records
  (`:model=`) so `agents sync` keeps it. `publish_agent` needs an evaluator following the new
  `agent-evaluation` skill, requires `tools`, and refuses an agent that can delegate.
- `serve --client <token>`: setup writes it into every MCP entry so the server knows which
  client it acts for (`doctor` flags an entry without it, `doctor --fix` adds it).
- Managed skill `agent-evaluation` (hard gates and a 16-point rubric for a vault agent), and
  `evolution` v14: the MCP agent flow (search, install, delegate, report), when to use
  `usage_report`, and the review reminders mention `agent-evaluation` and `publish_agent`.
- Client registry (`src/clients/`): one spec per client, with version ranges and capabilities
  (OpenCode 1.x and 2.x differ in the delegation tool, plugin export, per-call models and hot
  reload). `<cli> --version` is run only by `setup` and `doctor`, stored in `client_versions`
  (schema v7); `doctor` warns when it changed since setup or is newer than the last tested
  version, and hooks only read the stored value.
- Local usage telemetry (`events` table, schema v8): searches, suggestions, loads, outcomes,
  publishes and rejections, delegations, reminders, agent installs, updates, removals and
  promotions, MCP and hook errors, with the client and its version. Queries are truncated and
  credential-filtered, and no prompt text, file contents or absolute paths are stored. Rows are
  kept 180 days (pruned at most once a day), never exported, never sent anywhere.
  `skillvolution telemetry summary|events [--since D] [--json]` and the `usage_report` tool read it.
- `agents models add|remove|enable|disable CLIENT TIER MODEL` over ranked `client_models`
  (schema v9, replacing `agent_models`; existing rows become priority 0). File generation takes
  the best enabled model of the tier. `set` and `unset` keep working; a model with an unknown
  provider is listed as such.
- Session start for Claude Code and OpenCode: the catalog gets an agents block (installed agents,
  then vault agents not installed), except in subagent sessions; managed agent files behind the
  vault are refreshed (never hand-edited ones, nor an update that `sync` flags for a tier change,
  added skills or widened tools: the catalog lists it as needing review); and an agent used in most projects is promoted to
  a per-user install once a day, with its managed project copies retired. `agents promotion`
  shows and sets the thresholds (default: 30 days, 75% of active projects, more than 5 projects,
  3 delegations each); `doctor` reports candidates and promotes them with `--fix`.
- `publish_rejected` events are also recorded for refused `publish_skill` calls.
- `hook delegation` and `hook reminder`: the OpenCode plugin records its delegations and fired
  review reminders through them, so OpenCode delegations count toward promotion.

### Changed

- Agent files written inside a project are kept out of git through anchored lines in
  `.git/info/exclude` (the common git directory in a worktree), and `agents remove` takes them
  back out. This applies to `agents add/remove/sync` too, so those commands now edit that file.
- `publish_agent` counts as a review for the Stop hook and the OpenCode plugin, and the review
  reminder names `agent-evaluation` and `publish_agent`.
- `hook session-start --client` and `hook prompt --client` accept `opencode`, which the
  plugin now passes, so OpenCode's catalog and `suggest` events are its own.
- Generated agent files always deny delegation (Claude Code `disallowedTools: Agent, Task`,
  OpenCode `task: deny`), not only when the agent declares `tools`; files regenerate on the next
  sync or session start.

## [v0.6.1]

_2026-11-27_

> Not released on its own: no `v0.6.1` tag, GitHub release or binaries were published.
> These changes first shipped in v0.7.0.

OpenCode 2.x: the Skillvolution plugin failed to load there ("Plugin must export a default
definition with an id and an effect or setup function"), so OpenCode 2.x sessions got no
catalog, no skill suggestions, no review reminder and no delegation tracking. Rerun
`skillvolution setup` to install the new plugin file (`skillvolution doctor --fix` also
refreshes a global install).

### Fixed

- `skillvolution.js` now has a single `export default { id, server, setup }` that loads in
  both plugin systems: OpenCode 1.x runs `server` (unchanged hooks), OpenCode 2.x runs
  `setup`, which injects the catalog and suggestions through `session.hook("context")` and
  `session.hook("prompt")`, tracks work and delegations through
  `tool.hook("execute.after")`, and ends turns on the `session.execution.*` and
  `session.deleted` events.
- Delegations to managed vault agents are recognized through both `task`/`subagent_type`
  (1.x) and `subagent`/`agent` (2.x); a failed 2.x tool call is not counted as work.

## [v0.6.0]

_2026-11-06_

Subagents: the vault can now hold agent definitions next to skills and generate client
files from them. The vault migrates to schema v6 on first use: run
`skillvolution backup <path>` before upgrading (an older binary can't open it), then rerun
`skillvolution setup` (or `skillvolution doctor --fix`) to install the `evolution` v13 skill.

### Added

- A second kind of vault entry, `agent` (`AGENT.md`: `tier` high|mid|low, optional `effort`,
  `tools`, `skills`, `scope`), fixed on an id's first publish. Agents are excluded from
  search, the catalog and suggestions. `publish` accepts `AGENT.md` files and
  `PATH/*/AGENT.md`; `list --kind agent` shows the tier (`no agents` when empty); `get`
  prints an agent as `AGENT.md`, and also the built-ins; `show` displays kind, tier, tools
  and skills.
- `skillvolution agents models [set CLIENT TIER MODEL [--effort E] | unset CLIENT TIER]`,
  `add ID... [--global | --project KEY] [--force]`, `remove ID... [--global]`,
  `sync [--apply [--force]] [--global | --project KEY]` and `import PATH [-o DIR]` generate
  Claude Code and OpenCode agent files, with marker and hash ownership. Sync is a dry run
  without `--apply` and never automatic; `--force` overwrites foreign or hand-edited files
  after a backup. OpenCode files carry an explicit `permission:` map, and a same id at both
  project and user level is warned about.
- Built-in agents `sv-high`, `sv-mid` and `sv-low`, available without a vault row.
- Generated agent files pin each skill as `id vN (#hash)`, a content digest, so new text under
  the same version number rewrites the file; `agents sync` flags it (`! skill X vN content
  changed`) and says which pin changed instead of "rendering changed". Skills that are not
  available are left out of the file (`! skill X dropped (not available)`), and deprecated
  ones get a `[warning] agent X: skill Y is deprecated` from `add`, `sync` and `doctor`.
- `purge ID --version N` of a skill's current version is refused when agents list it, like a
  full purge (`--force` overrides).
- Claude Code agents that deny `edit` also deny `MultiEdit`.
- `agents import` of a generated project-scoped agent keeps `scope: project` and its tags;
  `import` of an export with unknown agent `meta` keys is rejected with a clear message.
- `purge` refuses a skill that an agent lists in `skills:` unless `--force`.
- Agent validation: `tier` is required, `tools: []` is rejected (omit it for all tools),
  `skills:` must be published skills visible from the agent's scope (at most 8, needs `mcp`
  in `tools`), and `sv-*` plus client built-in and managed-skill names are reserved ids.
- `doctor` agent checks (warn-only): hand-edited, outdated, missing, deprecated or non-agent
  files, same id at both levels, no model for a tier, unavailable `skills:`, catalog size.
- The Stop hook and the OpenCode plugin count a delegation to a managed vault agent as work
  that needs an outcome report (`report_skill_outcome` accepts the agent id with the
  version from the file's marker).

### Changed

- Agent skill availability is
  checked against the agent's own scope; importing an edited managed agent file notes the
  edits it does not import and an older marker version; `purge` warns about skills an agent's
  newly current revision lists that are unavailable, and its skill warning points to
  `agents sync --apply` when a published version remains; `export` keeps unknown agent meta
  keys verbatim; the agent-id conflict message mentions `skillvolution publish` only over MCP.
- The vault opens with `synchronous=NORMAL` when WAL actually took effect: commits no longer
  fsync one by one, so concurrent writers stop timing out on a busy disk. An OS crash or power
  loss can lose the last commits; the vault is never corrupted.
- `export` writes format version 2 when agents are present; older binaries refuse it.
- `get_skill` refuses an agent id and tells the model to delegate to it.
- `evolution` v13 covers reporting on delegated agents.
- The review reminder ends with `Delegated vault agents to report: <id> v<N>, ...` when the span
  delegated to managed vault agents (Claude Code hook and OpenCode plugin). The OpenCode plugin
  ignores a subagent session's own loads and reports (only its file edits count toward the
  parent) and finds project agents under the plugin's `worktree`.
- `agents add --force` backs up a foreign file containing the managed marker, takes backups
  only after validation and handles repeated ids once; `agents remove` exits 1 when only a
  foreign or edited file exists; `agents import DIR` reports `[rejected]` files and continues;
  symlinked `$HOME` is recognised; `purge --force` names every agent still listing the skill;
  `doctor` advice for user-level agent files says `--global`.
- Agent files deny delegation when restricted (Claude Code `Agent, Task`, OpenCode `task: deny`;
  `task: allow` otherwise), Claude's `shell` covers `Bash, PowerShell, Monitor`, and listed vault
  skills are pinned as `id vN` (`agents sync` flags `skill ID vA -> vB`; `add` notes the pinning
  for agents with shell or edit). The hash ignores only the marker line at its position.
  `agents import` notes widened or dropped settings, and sends `[rejected]` lines to stderr
  without `-o`. `import` (vault) lists imported agents and says to review with `agents sync`.
  Agent metadata rejects unknown fields.
- The Claude Code Stop hook gets `--project KEY` in project installs (re-run `setup` to refresh).

### Fixed

- `agents add --force` backs up a non-UTF-8 foreign file; `purge --force` warns about agents when
  the last published revision goes but superseded rows remain.
- Descriptions containing `#` or escaped quotes survive a `get` then `publish --replace`
  round trip, and a UTF-8 BOM at the start of a `SKILL.md`/`AGENT.md` is handled.

## [v0.5.0]

_2026-11-04_

Sharper prompt-time suggestions (Spanish prompts included), manual publishing and
editing of skills from the CLI, `doctor --fix`, and accountability for loaded skills.
The vault migrates to schema v5 on first use: run `skillvolution backup <path>` before
upgrading, then rerun `skillvolution setup` (or `skillvolution doctor --fix`) to install
the `evolution` v11 and `skill-acquisition` v2 skills.

### Added

- `skillvolution publish PATH` publishes a `SKILL.md` yourself (you are the evaluator,
  so no verdict is needed), or every `PATH/*/SKILL.md` of a directory such as
  `~/.claude/skills`, with one `[published]/[skipped]/[rejected]` line per file. The
  frontmatter supplies `name`, `description`, `tags` and `scope`; every problem is
  reported at once with a template; `--replace` publishes a new version. All other
  validation, including the credential scan, still applies. The `evolution` skill
  forbids agents from running it unless the user asks for a specific file.
- `skillvolution search`, `list` and `get`: `get` prints a skill as a `SKILL.md` that
  `publish --replace` accepts, so a skill can be fetched, edited and republished.
- `get_skill` loads are recorded (once per version, project and UTC day; schema v4).
  `skillvolution outcomes` shows `loaded` and `unreported` counts, and `--unreported`
  lists skills loaded without an outcome report. Loads are local telemetry: not
  exported or imported, and deleted by `purge`.
- `skillvolution doctor --fix` migrates the vault, rebuilds a broken search index,
  re-applies setup to clients that are configured but stale, and re-registers the
  Claude Code MCP server. It never configures a client you haven't set up and never
  touches a vault failing `quick_check`.
- A retrieval benchmark (`cargo test --test retrieval_eval -- --nocapture`): a fixed
  generic vault queried with English and Spanish prompts, with regression floors for
  search and prompt-time suggestions.

### Changed

- Prompt-time suggestions are much more precise: a hit needs two distinct non-generic
  keywords (fix, test, build, error and similar never count) matching its id, tags, or
  description in two different places (a compound tag like `docker-compose` or a
  hyphenated id is one place), the single whole-word id/tag path is gone, and hits
  scoring under half the top hit's score are dropped. Spanish developer words are
  translated to English through a built-in dictionary (inflections included), so
  Spanish prompts find English skills and stop prefix-matching unrelated English words.
- Two forms of one word in a prompt ("deploy deployment") count as one keyword toward
  the two-keyword suggestion gate.
- Search uses the porter stemmer (`restarts` finds `restarting`); the schema v5
  migration rebuilds the search index with it.
- Prompt keywords keep 2-letter technical terms (ci, go, js, db, ...) as whole words,
  and a skill whose current version has 2 or more net `not_applicable` reports is no
  longer suggested.
- Ranking: a republished skill carries half of its previous version's
  `helped - failed` record, so replacing a proven version no longer resets it to zero.
- Schema v5: a revision is only `published` or `superseded`. Legacy `draft` and
  `rejected` rows, and those in imported pre-v5 exports, become `superseded` with a
  `legacy <status>` note prefix.
- `setup` rewrites its own hook entries in their existing slot, never reorders foreign
  hooks, and keeps foreign hook groups that were already empty. It skips
  `claude mcp add-json` when the existing registration is identical, so a fully set-up
  client previews as `No changes.`. `doctor` counts a client as configured only when a
  file carries something setup owns, not a mere mention of `skillvolution`.
- `skill-acquisition` v2 searches the vault with English keywords even when the user
  writes another language.

### Fixed

- `publish` ignores YAML-style trailing comments in frontmatter values
  (`scope: project   # optional`), which used to be rejected or kept as part of the value.

## [v0.4.1]

_2026-10-10_

The first release that ships the v0.4.0 changes — per-prompt vault skill suggestions
(`hook prompt`), the `skill-evaluation` and `skill-acquisition` skills, and outcome
reports for every loaded skill; see v0.4.0 below. The `v0.4.0` tag's CI failed on
Windows and its GitHub release was published without binaries or installers. Rerun
`skillvolution setup` after upgrading to install the new skills and hooks.

### Fixed

- Releases are gated on CI for real: the release workflow's `host` job now requires
  the CI run to succeed. Before, a failing CI left the build jobs "skipped", which the
  generated condition accepted, so `v0.4.0` was published with only
  `dist-manifest.json` and `releases/latest/download/...` returned 404.
- `hook prompt` reads its whole stdin payload before it can fail open, so a client
  still writing the payload never gets a broken pipe.
- A `doctor` test compared a `/`-joined path against doctor's native output and
  failed on Windows.

## [v0.4.0]

_2026-10-04_

> The GitHub release for v0.4.0 has no binaries or installers: its CI run failed on
> Windows and the release workflow still published it with only `dist-manifest.json`, so
> its download links 404. Install v0.4.1 instead (see v0.4.1).

### Added

- `setup` now installs three managed skills per client, each at
  `skills/<name>/SKILL.md` with its own `skillvolution-managed:<name>:vN` marker:
  `evolution` (now v11), `skill-evaluation` (the evaluator subagent's rubric: hard
  gates, a 16-point rubric, and the verdict format `publish_skill` expects), and
  `skill-acquisition` (what an agent follows when it notices mid-task that it lacks
  the know-how). `doctor` checks each skill's version, `setup --remove` deletes each
  owned file and any directory left empty, and a user's own file at one of those paths
  is refused by `setup` ("unowned") and skipped by `--remove`. The `AGENTS.md` block
  and the Cursor rule mention the new skills.
- New `skillvolution hook prompt` subcommand: prompt-time retrieval. It extracts up to
  16 keywords from the submitted prompt (English and Spanish stopwords dropped,
  accents folded), searches the vault, and suggests at most 3 of the top 5 hits that
  match one keyword in their id or tags or two across id, description, and tags; skills
  with two or more net failures are never suggested and a prompt with fewer than two
  keywords is not searched. `setup` wires it as `UserPromptSubmit` for Claude Code,
  Codex, and Devin (Devin not yet verified against a live session) and `BeforeAgent`
  for Gemini CLI, and the OpenCode plugin calls it for each top-level user message
  through `chat.message`. Cursor is not wired: its `beforeSubmitPrompt` cannot inject
  context.
- `get_skill` results carry a `next` field asking the agent to verify the procedure and
  call `report_skill_outcome` with the loaded id and version.

### Changed

- Loading a skill is now work the review reminder holds the agent to: a successful
  `get_skill` counts like a file edit in the Claude Code transcript scan, the
  flag-tracked clients' tool-use hook, and the OpenCode plugin. The reminder
  (`STOP_REASON`, identical in the OpenCode plugin) now asks for an outcome report on
  every loaded skill and names the `skill-evaluation` skill for the evaluator subagent.
- MCP tool descriptions and `initialize` instructions mention per-request suggestions,
  saying which skill is being applied, and the `skill-acquisition` skill; the
  session-start catalog header points to `skill-acquisition` and says matching skills
  are also suggested with each request.
- Project-scope hook commands for `prompt` carry `--project 'KEY'`, like `session-start`.

### Fixed

- Claude Code sessions visibly check the vault again: `hook session-start`
  now sends the catalog as `hookSpecificOutput.additionalContext` JSON
  instead of plain stdout (which arrived as a "hook success" status line),
  and its header asks the agent to say in one line which vault skill it is
  applying, or that none matched, before non-trivial work.
  The OpenCode plugin unwraps that JSON and still accepts plain text.

## [v0.3.1]

_2026-09-27_

### Fixed

- A global OpenCode `opencode.jsonc` with trailing commas no longer makes
  `setup` (and `doctor`) fail: trailing commas in a `.jsonc` config are now
  accepted. Comments are still refused, since rewriting the file would drop them.
- The evolution skill (v9) gives the evaluator subagent the server's field
  limits (one-line reason and description within 280 bytes, tag format,
  `expected_version` 0 for new ids), so its verbatim output no longer gets
  rejected by `publish_skill`.

## [v0.3.0]

_2026-09-27_

### Added

- New clients: **Codex CLI**, **Gemini CLI**, and **Cursor** — full `setup`
  support (MCP entry, hooks, skill file, permissions) in both global and
  `--project` modes.
- `skillvolution doctor` — read-only health checks for the vault and every
  configured client (`--json` for machine-readable output).
- `skillvolution relocate PATH` — moves the vault to a new path, verifies
  the copy, repoints global client configs (keeping each configured binary
  path), and renames the old file to `.relocated.bak`.
- `skillvolution purge`, `export`, `import`, and `backup` — hard deletion
  with `secure_delete` + `VACUUM`, JSON export/import (format
  `skillvolution-export` v1) with merge semantics, and `VACUUM INTO`
  backups.
- `setup --remove` and `setup --dry-run` — surgical uninstall that keeps
  every entry setup doesn't own, and a unified-diff preview that writes
  nothing.
- `SKILLVOLUTION_DB` environment variable as the default vault path, plus a
  vault-location prompt and a warning when the database sits on a network
  filesystem.
- macOS and Windows release targets and a PowerShell installer
  (`install.ps1`).
- Windows legacy vault path fallback: if `%LOCALAPPDATA%\skillvolution\skills.db`
  doesn't exist but a legacy `%USERPROFILE%\.local\share\skillvolution\skills.db`
  vault does, the legacy vault keeps being used.

### Changed

- Project-scope MCP entry replaced whole (discarding any pre-existing `env`,
  `cwd`, or `url` on that entry), a security hardening against pre-seeded keys
  in untrusted repos; global entries continue to merge and preserve user keys.
- `relocate` validates every global client config it would repoint first (a
  config that can't be read aborts with nothing written), keeps `-wal`/`-shm`
  sidecars renamed alongside the backup, prints a hint when the CLI's default
  vault was relocated, and correctly matches Windows canonical paths.
- `purge` warns when it cannot compact while another connection (an AI client's
  MCP server) holds the vault open, so purged content may linger until a later
  purge compacts it.
- `import` rejects revisions and outcomes whose id differs from the skill they
  are listed under, preventing incorrect vault state.
- MCP `tools/call` no longer answers invalid notifications (missing `name`
  parameter).
- Vault schema v3 with an ordered migration chain: FTS entries addressed by
  `rowid`, one outcome per skill/version/project/UTC day (last report wins),
  legacy drafts retired, and hook-state pruning.
- Devin-style hook state is updated atomically and shared by all
  flag-tracked clients (Devin, Codex, Gemini, Cursor).
- All hook entry points fail open: errors go to stderr and the process
  exits 0.
- `show` defaults to the latest revision when `--version` is omitted.
- Secret scanning widened (credential URLs, webhooks, more token shapes);
  local-development connection strings like `user:pass@localhost` stay
  publishable.
- OpenCode plugin hardened: correct project-key baking, robust session
  handling, and JSON-literal rendering checked by `node --check` in CI.
- Setup writes and JSON merges hardened; clients modeled as a single enum
  with per-scope `changes`/`removals`; the interactive prompt re-asks once
  on an invalid answer.
- Releases are gated on CI (`plan-jobs = ["./ci"]`); installers gained
  version pinning and a fixed TTY probe.
- `install.sh` exits on INT/TERM instead of resuming after cleanup;
  `install.ps1` no longer closes the caller's session under `irm | iex`.

### Fixed

- `doctor` per-client failures are now isolated: a client whose config can't be
  read or parsed gets its own `[fail]` check and the report continues. Adds a
  `vault: relocated` warning when the vault file is missing but a
  `<path>.relocated.bak` backup exists. Deprecated skills with a published
  revision no longer count as search-index orphans.
- Hook review spans: a failed review tool call no longer counts as a
  review, and each transcript span is judged once.
- Doubled slashes in dry-run diff headers for absolute paths.
- `doctor` compares a client against its configured binary when that binary
  still exists.
- The evolution skill (v8) now spells out every server-enforced publish
  rule so agents stop hitting avoidable rejections.

## [v0.2.1]

_2026-09-22_

> Not released on its own: no `v0.2.1` tag, GitHub release or binaries were published.
> These changes first shipped in v0.3.0.

### Fixed

- Stop-hook feedback is delivered as `additionalContext` instead of
  stderr + exit 2, so Claude Code continues the same turn.

## [v0.2.0]

_2026-09-22_

### Added

- Publishing requires an evaluator verdict (`keep global` / `keep project`)
  bound to scope, with content validation and secret scanning enforced
  server-side.
- Search results are ranked by outcomes (helped vs. failed reports).

### Changed

- `CLAUDE.md` is untracked and covered by `.gitignore`.

## [v0.1.2]

_2026-09-21_

> Not released on its own: the `v0.1.2` tag exists only locally (it was never pushed to
> GitHub), so no release or binaries were built. These changes first shipped in v0.2.0.

### Added

- Devin CLI client in `setup`.
- The evolution skill now has the agent dispatch a fresh evaluator subagent
  automatically instead of asking first.

## [v0.1.1]

_2026-09-15_

### Changed

- Install and configure in one command: the installer runs `setup`.
- Clients are configured once per user (global setup); the project is
  detected at runtime from the enclosing git repository.
- Project-key derivation extracted into a shared module.

### Fixed

- Assorted bugs found in pre-release review.

## [v0.1.0]

_2026-09-15_

Initial release: SQLite vault with FTS5 search and outcome tracking, MCP
server over stdio, Claude Code and OpenCode setup, client hooks, the
evolution skill, and a `curl | sh` installer built with cargo-dist.
