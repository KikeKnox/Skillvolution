# Skillvolution

**A self-improving toolkit for AI coding agents, shared across tools.** Your agents write,
review and rank their own skills and subagents, and what one learns in Claude Code, the others
use in Codex CLI, Cursor, Gemini CLI, OpenCode and Devin CLI.

[![CI](https://github.com/KikeKnox/Skillvolution/actions/workflows/ci.yml/badge.svg)](https://github.com/KikeKnox/Skillvolution/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/KikeKnox/Skillvolution)](https://github.com/KikeKnox/Skillvolution/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)

The model doesn't change. What changes is the know-how and the helpers it works with.

When an agent works something out the hard way, it turns the lesson into a **skill**: a short
procedure with when to use it, the steps, the pitfalls and how to check it worked. A separate
reviewer agent decides whether it is worth keeping. From then on, any agent in any of your
projects, in any of six clients, finds that skill when it meets the same work, applies it, and
reports whether it helped. Skills that help rise; skills that fail sink; better versions
replace older ones. Reusable **subagents** (a reviewer, a docs writer…) evolve the same way.

All of it lives in one local SQLite file. No server, no account.

## One turn of the loop

A test that stops a background daemon failed once in CI on Ubuntu, with
`the daemon did not exit in time`, and never failed locally. The agent found the cause: the code
told the old daemon from a restarted one by the inode of its socket file, and ext4 gives a file
recreated in the same directory the inode the old one just freed. A probe confirmed it (same
inode 200 times out of 200), and local runs passed only because `/tmp` there is tmpfs, which
does not reuse inodes.

1. **Learned.** At the end of the session the agent wrote the lesson up as a candidate skill,
   with the probe and its result as evidence.
2. **Reviewed.** A fresh reviewer agent, which had not done the work, compared it with the
   vault (nothing similar), scored it against a fixed rubric, and kept it for every project.
3. **Published.** It is now in the vault:

   ```markdown
   ---
   id: unix-socket-inode-reuse-daemon-identity
   description: Use when telling daemon instances apart, or waiting for a daemon to exit or
     restart, by the inode of its Unix socket, pid or lock file: ext4 reuses the freed inode,
     so a new instance looks like the old one
   ---
   ## When to use
   - Code waits for "the daemon serving this socket changed" by comparing st_ino before and after…
   ## Procedure
   1. Check whether the filesystem reuses the inode (a 10-line probe)…
   2. Identify the daemon by the peer's process id instead (SO_PEERCRED)…
   ## Pitfalls
   - Local runs pass: tmpfs hides it, and a long socket path silently falls back to tmpfs…
   ## Verification
   - On ext4 the probe prints 200 / 200 reused…
   ```

4. **Reused.** The next agent about to identify a process by an inode, whether in Claude Code,
   Codex or Cursor, in this project or another, gets this skill from its search and starts from
   the answer. Its report (helped, failed, did not apply) moves the skill up or down.

## What you get

- **Agents that build their own toolkit.** They search the vault before non-trivial work,
  apply what they find, and turn new, verified lessons into skills at the end.
- **A reviewer between the agent and the vault.** Every candidate is compared with what the
  vault already holds and judged by a separate agent against a fixed rubric. Duplicates are
  dropped, improvements become the next version of the skill they improve, and nothing is
  published without a keep verdict.
- **Ranking by results.** Each skill and subagent carries a record of how often it helped or
  failed, and search ranks by that record as well as by relevance.
- **Subagents that evolve too.** The vault stores subagents with one bounded role each,
  installs them on a model ranked for the job, records a verdict for every delegation, and
  installs one for your whole user once most of your projects use it.
- **Shared across tools and projects.** Claude Code, OpenCode, Devin CLI, Codex CLI, Gemini CLI
  and Cursor all read and write the same vault. Export it to JSON to carry it to your other
  machines.
- **Search by meaning, offline.** An optional local model (System 1, about 210 MB, CPU only)
  finds a skill from a plain description of the work, in English or Spanish, even when they
  share no words. Without it, search uses keywords.

## Quick start

Linux / macOS:

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/KikeKnox/Skillvolution/main/install.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/KikeKnox/Skillvolution/main/install.ps1 | iex"
```

The installer finds your AI clients, asks which to set up, and offers System 1. Then:

```bash
skillvolution doctor      # checks the install; says what to fix
```

Work as usual. After a few sessions, see what your agents have built and how it is doing:

```bash
skillvolution list        # the skills your agents can find from this project
skillvolution outcomes    # how often each skill and subagent helped or failed
```

More install options and building from source: [docs/guide.md#install](docs/guide.md#install).

## How it works

```mermaid
flowchart LR
    task(["New task"]) --> search["Search the vault<br/>for this work"]
    search --> apply["Apply the skill<br/>or delegate to a subagent"]
    apply --> report["Report: helped,<br/>failed or n/a"]
    report --> learned{"Learned something<br/>new and verified?"}
    learned -- yes --> review["Separate reviewer agent<br/>compares and judges it"]
    review -- keep --> vault[("Vault<br/>one SQLite file")]
    report --> vault
    vault -- "ranked by relevance<br/>and track record" --> search
```

Setup installs this loop into each client as a skill (`evolution`), plus hooks that remind the
agent to follow it. The details: [docs/architecture.md](docs/architecture.md).

## Documentation

| Doc | Contents |
|---|---|
| [docs/guide.md](docs/guide.md) | Install, setup, System 1, subagents, curation, several machines, upgrading, uninstall, safety and limitations, FAQ |
| [docs/cli.md](docs/cli.md) | Every command, flag, exit code, and the MCP tools |
| [docs/integrations.md](docs/integrations.md) | What setup writes for each client, and how each one is hooked |
| [docs/configuration.md](docs/configuration.md) | Environment variables and file locations |
| [docs/architecture.md](docs/architecture.md) | Modules, data model, ranking |
| [docs/troubleshooting.md](docs/troubleshooting.md) | Symptom, cause, fix |
| [CHANGELOG.md](CHANGELOG.md) | Release notes |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Building, testing, adding a client, releasing |

## License

[MIT](LICENSE)
