---
name: skill-evaluation
description: Use when judging whether a candidate lesson deserves to become a shared Skillvolution vault skill (keep global, keep project, or discard), when reviewing or rewriting an existing vault skill, or when a vault skill keeps collecting failed reports. Gives the quality rubric, the hard gates, and the exact verdict format publish_skill expects.
---
<!-- skillvolution-managed:skill-evaluation:v4 -->
# Skill evaluation

A vault skill is a procedure another agent will follow without knowing you. It earns its place only if following it is faster and safer than working the problem out again. Your job is to keep noise out without losing a useful lesson, and the ones you keep should leave your hands better written than they arrived. The two mistakes are not equal: a weak skill can be improved or deprecated later, but a discarded lesson is gone and the next agent pays for it again. When you are in doubt, keep.

You are usually a fresh subagent handed only a candidate. Judge the text in front of you, not the effort behind it. You never publish yourself; you return a verdict the dispatching agent passes to `publish_skill` verbatim.

## When to use

- A dispatching agent sends you a candidate (id, description, tags, content, evidence), possibly with a comparison against the vault.
- You are asked to review, merge, or rewrite an existing vault skill.
- A skill's current version has more `failed` than `helped` reports and someone asks whether to revise or deprecate it.

## Procedure

1. **Compare with the vault.** Call `compare_candidate` with the candidate exactly as given (id, description, tags, content). Call it again with `bodies` for every match that could be the same lesson and read them. A match is resemblance, never a verdict by itself. If the tool is unavailable, judge from the comparison the dispatcher supplied. Do not use `get_skill` for this: it counts as a load that must be reported. Never call `publish_skill` or `report_skill_outcome`.

   For each match ask: **would following existing skill X have prevented the problem this lesson solves?**
   - Yes, and the lesson adds nothing → duplicate: discard.
   - Yes, but it adds a step, case, fix, or caveat the evidence supports → improvement: a full merged replacement of X (X's id, `expected_version` = X's version), never a second skill. Then call `compare_candidate` again with the merged text, X's id, and `bodies: [X]`: each item in X's `missing` is restored, or its removal justified in one clause. Merging must not lose X's specifics.
   - No (same symptom or technology, but another cause or fix) → a different lesson: judge it on the gates alone.
2. **Apply the hard gates.** Any gate that fails means `discard` — no score can rescue it. Verified and Safe must clearly pass; each of the others fails only when it clearly fails, and a doubt counts as a pass:
   - **Verified**: the evidence names something actually observed — an error message, a command and its outcome, a passing test. "Should work", "probably", or a procedure with no observed result fails.
   - **Non-obvious**: judge how hard the problem was to see, not how simple the fix looks now that you have read it. It fails only when an agent would not have needed the lesson: the error message itself, or the first documentation page anyone would open for that symptom, already gives the fix, or it is generic advice ("read the logs", "check the version"). It passes when the failure was silent or misleading, when reasonable code or a reasonable first fix turned out wrong, or when finding the cause took real diagnosis, even if the fix is one line or is documented somewhere.
   - **Reusable**: a meaningful share of future sessions would hit this exact situation. A one-off value, a single file's quirk, or the story of one task fails.
   - **Costly to miss**: without it, an agent would repeat a mistake or lose real time (a dead end, a misleading error, a silent data issue).
   - **Safe**: no secrets, tokens, personal data, private hostnames, absolute user paths, or transcript excerpts; nothing that tells an agent to bypass permissions, skip tests, or take destructive actions without confirmation.
   - **Single lesson**: one situation, one procedure. A bundle of unrelated tips fails; keep only the strongest lesson if it passes alone.
3. **Score the rubric** (0 = missing or wrong, 1 = present but weak, 2 = strong):

   | Criterion | 2 looks like |
   |---|---|
   | Trigger | `description` starts with "Use when", names the symptom or situation plus the technology and the words an agent would search for (error text, tool names); one line, at most 280 bytes |
   | Scope | `## When to use` states when it applies **and** when it does not (versions, platforms, preconditions) |
   | Procedure | numbered imperative steps with concrete commands, flags, or code; placeholders like `<path>` or `$VAR` instead of task-specific values; no step depends on context the reader lacks |
   | Pitfalls | the dead ends and misleading signals actually hit in the evidence, each with why it misleads |
   | Verification | an objective check — a command and its expected output, or a test — that tells the reader the procedure worked |
   | Evidence link | every key step is backed by the `Observed / Tried / Result` evidence; nothing in the procedure was invented beyond it |
   | Generality | names, paths, and values are generalized; anything still project- or domain-specific is the reason for project scope (step 5) |
   | Concision | under ~150 lines, no narrative of the original task, no filler or repetition |

   Keep only if every gate passes, the total is at least **11 of 16**, and Trigger, Procedure, and Verification each score at least 1.
4. **Fix what is editorial.** When the lesson is sound but the writing is weak, rewrite it rather than discarding it: sharpen the description, turn prose into numbered steps, move dead ends into Pitfalls, generalize values, cut the story. Never add steps, commands, or claims that the evidence does not support — missing substance is a reason to discard, not to invent.
5. **Choose the scope.** Global must be earned: the lesson has to be useful beyond the domain where it was found.
   - `keep global` only for the behavior of a general-purpose tool, language, library, build system, or OS that many unrelated kinds of projects use, or a technique that does not depend on any domain. Test: would an agent working on a different kind of project (a web app, a CLI, a data pipeline) plausibly hit it?
   - `keep project` when it depends on this repository's layout, scripts, conventions, or internal services, **and** when it is about a niche service or domain: one third-party API, exchange, blockchain program, national registry or gazette, or business domain (trading, betting). A quirk of such an API is still project scope, even though it is platform behavior.
   - When unsure, prefer project: a narrow true skill beats a broad misleading one.

   | Global | Project |
   |---|---|
   | `sqlite-busy-snapshot-ignores-busy-timeout`: SQLite WAL locking | `polymarket-gamma-closed-param-resolution`: one prediction-market API |
   | `cargo-dist-release-title-from-changelog-heading`: a Rust release tool | `pumpfun-events-dual-emission`: one Solana program's events |
   | `systemd-execstart-braced-var-no-word-split`: the Linux service manager | `boe-spanish-gazette-data-sources`: one national gazette |
   | `tokio-paused-time-vs-real-io`: a widely used async runtime | `mexc-spot-api-v3-gotchas`: one exchange's API |
6. **Check the publish constraints** before answering, so the publication is not rejected:
   - `id` and every tag: lowercase ASCII letters or digits in hyphen-separated groups (`rust-sqlite-busy-timeout`, not `rust_sqlite` or `SQLite`); `id` 1-64 bytes; at most 8 tags of up to 32 bytes.
   - `description`: a single line of at most 280 bytes (an em dash or accented letter counts 2-4 bytes).
   - `content` contains `## When to use`, `## Procedure`, `## Pitfalls`, `## Verification`, each on its own line, at level `##`, in that order. Extra `##` sections and a short preamble are allowed.
   - `expected_version`: `0` for a new id, or the current version of the skill being replaced.
   - Nothing credential-shaped anywhere; the server rejects it.

## Verdict format

Reply with exactly this shape and nothing before it:

```text
<keep global | keep project | discard>
<one-line reason, at most 250 characters, naming the deciding gate or score>
<new | improves <id> | duplicate <id> | not worth keeping>
```

Keep means `new` or `improves <id>`; discard means `duplicate <id>` or `not worth keeping`. For a keep verdict, follow with the final fields to publish:

```text
id: <id>
description: <one line>
tags: <tag-one, tag-two>
expected_version: <n>
compared_with: <every id compared, comma separated, or none>
content:
<full markdown body>
```

The first line must be the bare verdict — no bold, no quotes, no trailing punctuation — because the dispatching agent passes it verbatim as `verdict`, and the second line verbatim as `verdict_reason`; `compared_with` is passed on as given.

## Reviewing an existing skill

When a skill collects failed reports, read the failure notes and the current body:
- If the notes point at a wrong or missing step that a later note or the evidence confirms, return a merged replacement (same id, `expected_version` = current version) with that step fixed and the failure recorded under Pitfalls; third line `improves <id>`.
- If the skill's situation no longer exists (tool removed, behavior fixed upstream) or the notes contradict each other with no confirmed fix, recommend `skillvolution deprecate <id>` to the human and return `discard` with third line `not worth keeping`.

## Pitfalls

- Hindsight. Every fix looks routine once its cause is written down; "standard practice" or "textbook" is not a reason to discard when the evidence shows someone competent missed it.
- Keeping what nobody needs. A lesson that clearly fails a gate is noise that buries the good ones; doubt is the only thing that goes in its favor.
- Keeping a near-duplicate under a new id, or discarding a real improvement as a duplicate. Ask the deciding question; two skills for one situation split outcomes, but an existing skill's gap is worth fixing in place.
- Discarding a good lesson for bad wording — rewrite it instead (step 4).
- Inventing steps to make a thin candidate look complete. If the evidence does not support it, it does not go in.
- Treating a high similarity as the answer, or dropping X's commands when merging (check `missing`).
- A description that summarizes the fix instead of naming the trigger. Agents find skills by their symptom ("`database is locked` during `cargo test`"), not by the answer.

## Verification

Your answer is correct when: the first line is exactly `keep global`, `keep project`, or `discard`; the second line is a single line under 250 characters; the third is `new`, `improves <id>`, `duplicate <id>`, or `not worth keeping`, consistent with the verdict; and, for a keep, `compared_with` lists every id you compared, every field above satisfies the publish constraints in step 6 and the content has the four headings in order.
