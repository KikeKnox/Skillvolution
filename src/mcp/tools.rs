use serde_json::{Value, json};
use skillvolution_system1::protocol::THRESHOLD;

/// separated by single hyphens. Applies to skill ids and, separately, to each
/// tag (tags additionally cap at 32 bytes and 8 items — see `validate_tags`).
const ID_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

/// What the agent is asked to write as `query` when System 1 ranks the results.
const SYSTEM1_ASK: &str = "Describe what you are about to do in your next steps, with which technologies and which tools, in English even if the user writes another language";
/// The longest `query` (in characters) when System 1 is enabled.
pub(super) const SYSTEM1_QUERY_CHARS: usize = 2000;

fn system1_skills_description() -> String {
    format!(
        "Search the shared skill vault before starting a non-trivial task, and again whenever you hit something you don't know how to do. Ranks skills by how well they match what you describe, using a local model, and returns only those scoring at least {THRESHOLD:.3}, best first. Returns `skills` (metadata only: id, version, description, tags, the current version's helped/failed/not_applicable counts, and `score` — call get_skill for the body), `total`, `has_more` for pagination, and `engine` (`system1`, or `lexical` when the local model was unavailable and a keyword search answered instead). An empty query lists the catalog. "
    )
}
fn system1_agents_description() -> String {
    format!(
        "Search the vault's subagents visible from this project, before delegating work to a subagent. Ranks vault agents by how well they match what you describe, using a local model, and returns only those scoring at least {THRESHOLD:.3}, best first, with a `score`. An empty query lists them all. Returns `agents` (metadata only, never the prompt: id, version, tier, description, `installed` (local, global, both, or no) and `outdated` (an installed copy is an older version)), `total`, `has_more`, and `engine` (`system1`, or `lexical` when the local model was unavailable and a keyword search answered instead). Install one with install_agent, delegate to it by the name install_agent returns, then call report_skill_outcome with its id and version. "
    )
}

/// The tool list. With `system1`, the two search tools ask for a description of the next
/// steps (up to `SYSTEM1_QUERY_CHARS` characters) instead of English keywords (still in English).
pub(crate) fn tools(system1: bool) -> Value {
    let mut tools = all_tools();
    if system1 {
        for tool in tools.as_array_mut().into_iter().flatten() {
            let description = match tool["name"].as_str() {
                Some("search_skills") => system1_skills_description(),
                Some("search_agents") => system1_agents_description(),
                _ => continue,
            };
            tool["description"] = json!(format!("{description}{SYSTEM1_ASK}."));
            let query = &mut tool["inputSchema"]["properties"]["query"];
            query["maxLength"] = json!(SYSTEM1_QUERY_CHARS);
            query["description"] = json!(SYSTEM1_ASK);
        }
    }
    tools
}

fn all_tools() -> Value {
    json!([
        {
            "name": "search_skills",
            "description": "Search the shared skill vault before starting a non-trivial task, and again whenever you hit something you don't know how to do. Matches words in skill ids, descriptions, tags, and bodies, ranked by relevance and by reported outcomes: a skill with more failed than helped reports on its current version (plus half the record of its previous version) is demoted, so it can land below a weaker text match, while a proven one is promoted. Returns `skills` (metadata only: id, version, description, tags, and the current version's helped/failed/not_applicable counts — call get_skill for the body), `total`, and `has_more` for pagination. An empty query lists the catalog. Write queries as English keywords (technology, action, symptom) even when the request is in another language; if nothing fits, retry with a reformulation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "maxLength": 512, "description": "English keywords (technology, action, symptom), even for non-English requests, e.g. 'cargo flaky test timeout'"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
                    "offset": {"type": "integer", "minimum": 0, "default": 0}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "get_skill",
            "description": "Load the body of one published skill that matched your task, then tell the user in one line which skill (id and version) you are applying. Defaults to the latest published version. Only returns skills visible to the current project (global skills, plus this project's own); a deprecated skill still returns its body, with a `deprecated: true` flag. Loading a skill commits you to reporting it: after applying it, call report_skill_outcome with this id and version, as the result's `next` field says. Refuses vault agents: find them with search_agents, install with install_agent and delegate to them instead; an agent's prompt is never loaded into your context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "version": {"type": "integer", "minimum": 1}
                },
                "required": ["id"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "report_skill_outcome",
            "description": "After applying a skill loaded with get_skill, record whether it helped. Failures with a concrete note are the most valuable signal for improving skills. Also takes a vault agent id and version (from search_agents or install_agent), after delegating to that agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "version": {"type": "integer", "minimum": 1},
                    "result": {"type": "string", "enum": ["helped", "failed", "not_applicable"]},
                    "note": {"type": "string", "maxLength": 2048, "description": "What happened when the skill was applied; for failures, which step was wrong and why"}
                },
                "required": ["id", "version", "result", "note"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true}
        },
        {
            "name": "publish_skill",
            "description": "Publish a new skill or a complete replacement of an existing one, visible to agents immediately. Publish only lessons that a fresh-context evaluation judged worth keeping: verified, reusable, non-obvious. `scope` is fixed on an id's first publish and can't change on later revisions. `content` must contain the headings `## When to use`, `## Procedure`, `## Pitfalls`, and `## Verification`, in that order (extra `##` sections are fine). `description`, `content`, and `evidence` are scanned for credential-shaped values and the publish is refused if one is found. `verdict` must be exactly \"keep global\" or \"keep project\" (compared case-insensitively after trimming) and must agree with `scope`. Agents are published with publish_agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "Stable lowercase-hyphenated id, e.g. 'rust-sqlite-busy-timeout'"},
                    "description": {"type": "string", "maxLength": 280, "description": "One line starting with 'Use when', naming the situation that should trigger the skill"},
                    "tags": {"type": "array", "items": {"type": "string", "maxLength": 32, "pattern": ID_PATTERN}, "maxItems": 8},
                    "content": {"type": "string", "maxLength": 65536, "description": "Full markdown body with sections: When to use, Procedure, Pitfalls, Verification"},
                    "evidence": {"type": "string", "maxLength": 16384, "description": "Observed / Tried / Result: what actually happened in this session"},
                    "expected_version": {"type": "integer", "minimum": 0, "description": "Current published version of the skill, or 0 for a new skill"},
                    "scope": {"type": "string", "enum": ["global", "project"], "default": "global", "description": "project when the lesson only applies to this repository"},
                    "verdict": {"type": "string", "enum": ["keep global", "keep project"], "description": "The fresh-context evaluator's verdict line, verbatim. A discard verdict must never be published."},
                    "verdict_reason": {"type": "string", "maxLength": 280, "description": "The evaluator's one-line reason for that verdict, verbatim"},
                    "replaces_proven": {"type": "boolean", "default": false, "description": "Set true only when replacing a version with more helped than failed reports, after merging its content rather than rewriting it"},
                    "compared_with": {"type": "array", "items": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN}, "description": "The vault entries the evaluator compared this candidate with (see compare_candidate); required for a new id when an existing entry resembles it"}
                },
                "required": ["id", "description", "content", "evidence", "expected_version", "verdict", "verdict_reason"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false}
        },
        {
            "name": "usage_report",
            "description": "Read-only summary of local Skillvolution usage telemetry over all projects (not just this one), for when the user asks how Skillvolution is performing or after repeated failures. Returns `since`, `events`, `searches`/`searches_empty`, `loaded_without_report` (skills loaded with get_skill and never reported, per id and version), `usage` (sessions, loads and delegations by client, delegations by agent and model) and `errors` (mcp_error/hook_error by tool or hook and class). Counts only: never prompt text. `since` is YYYY-MM-DD or a number of days like 30d (default 30d); detailed events are kept 180 days. With `history: true` it returns lifetime totals instead, from permanent totals (`first_at`, `last_at`, `events`, `projects`, `events_by_kind`, `sessions_by_client`, `searches`/`searches_empty`, `loads_by_skill`, `delegations_by_agent`, `delegations_by_model`, `errors`); with `id` (a skill or agent id) that entry's lifetime history (`kind`, `created_at`, `versions` with uses per version, `first_used`, `last_used`, `uses`, `projects`, `counts` by event kind, `uses_by_client`, `outcomes`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": {"type": "string", "maxLength": 16, "default": "30d", "description": "Window start: YYYY-MM-DD or a number of days such as 7d"},
                    "history": {"type": "boolean", "default": false, "description": "Lifetime totals over every project instead of the window"},
                    "id": {"type": "string", "minLength": 1, "maxLength": 64, "description": "A skill or agent id, or a built-in agent name such as Explore: its lifetime history instead of the window"}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "search_agents",
            "description": "Search the vault's subagents visible from this project, before delegating work to a subagent. Matches words in agent ids, descriptions and tiers; an empty query lists them all. Returns `agents` (metadata only, never the prompt: id, version, tier, description, `installed` (local, global, both, or no) and `outdated` (an installed copy is an older version)), `total`, and `has_more`. Install one with install_agent, delegate to it by the name install_agent returns, then call report_skill_outcome with its id and version.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "maxLength": 512, "description": "English keywords for the work to delegate, e.g. 'review diff'"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
                    "offset": {"type": "integer", "minimum": 0, "default": 0}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "install_agent",
            "description": "Install a vault agent as a subagent file in this project for the client running this server (for every configured client when the server does not know its client), exactly as `skillvolution agents add` does; the file is kept out of git through .git/info/exclude. Files edited by hand or not generated by Skillvolution are never overwritten. Optionally pins `model`, which must be one of list_models' models for the agent's tier or a higher one. Returns `result`, one line per client with the path, version, how to delegate to it, and whether the client needs a restart to see it (`restart_needed`), plus `notes`. Never returns the agent's prompt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN},
                    "model": {"type": "string", "maxLength": 128, "description": "A model from list_models for the agent's tier or a higher one; omit for the tier's preferred one"}
                },
                "required": ["id"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true}
        },
        {
            "name": "list_models",
            "description": "List the enabled models of a tier (high, mid, low; all tiers when omitted) for the client running this server, best first, to pick one when delegating. An agent's tier is its minimum: pass that tier's first model by default, or a higher tier's model when the task justifies the cost. Each has `model`, `provider` (unknown when not configured), `effort`, `priority` (null for the compiled default) and `per_call`: how to pass it in the delegation call, or why the client cannot take a model per call (then reinstall the agent with install_agent and that model). `client` is required when the server was started without --client.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tier": {"type": "string", "enum": ["high", "mid", "low"]},
                    "client": {"type": "string", "enum": ["claude-code", "opencode"]}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "publish_agent",
            "description": "Publish a new vault agent (a subagent with a bounded role, a tier and an output contract) or a complete replacement of one, visible to search_agents immediately. Publish only an agent that a fresh-context evaluator following the agent-evaluation skill judged worth keeping. `content` is the agent's prompt: it must contain `## Output contract`, and may have `## Role`, `## Procedure` and `## Limits`, in the order Role, Procedure, Output contract, Limits. `tools` is required and must not be empty: declare only what the agent needs; a published agent is never allowed to delegate to other subagents. Every id in `skills` must be a published skill visible from the agent's scope, and needs `mcp` in `tools`. `scope` is fixed on an id's first publish. `description`, `content`, and `evidence` are scanned for credential-shaped values. `verdict` must be exactly \"keep global\" or \"keep project\" and must agree with `scope`. Returns the id and version, never the prompt; install it with install_agent to delegate to it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "Stable lowercase-hyphenated id, e.g. 'changelog-writer'; not sv-* nor a client built-in agent name"},
                    "description": {"type": "string", "maxLength": 280, "description": "One line starting with 'Use when', naming the work an orchestrator should delegate to it"},
                    "tags": {"type": "array", "items": {"type": "string", "maxLength": 32, "pattern": ID_PATTERN}, "maxItems": 8},
                    "tier": {"type": "string", "enum": ["high", "mid", "low"], "description": "The lowest model tier the work needs (a delegation may still run on a higher tier when one task justifies it): low for search, summaries and mechanical edits; mid for bounded implementation and review; high for design and hard debugging"},
                    "effort": {"type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Only to override the tier's effort"},
                    "tools": {"type": "array", "items": {"type": "string", "enum": ["read", "edit", "shell", "web", "mcp"]}, "minItems": 1, "uniqueItems": true, "description": "The tools the agent may use (read is always allowed); the generated subagent file also denies delegating to other subagents"},
                    "skills": {"type": "array", "items": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN}, "maxItems": 8, "description": "Vault skills the agent loads with get_skill before starting"},
                    "content": {"type": "string", "maxLength": 65536, "description": "The agent's prompt: ## Role, ## Procedure, ## Output contract (required), ## Limits"},
                    "evidence": {"type": "string", "maxLength": 16384, "description": "Observed / Tried / Result: the delegations that show the agent works"},
                    "expected_version": {"type": "integer", "minimum": 0, "description": "Current published version of the agent, or 0 for a new agent"},
                    "scope": {"type": "string", "enum": ["global", "project"], "default": "global", "description": "project when the agent only applies to this repository"},
                    "verdict": {"type": "string", "enum": ["keep global", "keep project"], "description": "The fresh-context evaluator's verdict line, verbatim. A discard verdict must never be published."},
                    "verdict_reason": {"type": "string", "maxLength": 280, "description": "The evaluator's one-line reason for that verdict, verbatim"},
                    "replaces_proven": {"type": "boolean", "default": false, "description": "Set true only when replacing a version with more helped than failed reports, after merging its content rather than rewriting it"},
                    "compared_with": {"type": "array", "items": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN}, "description": "The vault entries the evaluator compared this candidate with (see compare_candidate); required for a new id when an existing entry resembles it"}
                },
                "required": ["id", "description", "tier", "tools", "content", "evidence", "expected_version", "verdict", "verdict_reason"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false}
        },
        {
            "name": "compare_candidate",
            "description": "Lists the vault entries that resemble a candidate lesson (a skill, or an agent with kind agent), best first. The fresh evaluator calls it before its verdict, to judge the candidate against them: new, an improvement of one of them, or a duplicate. `engine` is `system1` (with each match's `similarity`) or `lexical` when the local model was unavailable. `bodies` takes skill ids and returns each one's full text and `missing`, the commands and code of that skill that the candidate would lose. Reading a body here is not loading it: no load is recorded. Agents' prompts are never returned. Nothing about the candidate is stored. A new id is only published when its best match was compared (`compared_with` of publish_skill and publish_agent).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["skill", "agent"], "default": "skill"},
                    "id": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN, "description": "The id the candidate would be published under"},
                    "description": {"type": "string", "maxLength": 280, "description": "The candidate's description, as it would be published"},
                    "tags": {"type": "array", "items": {"type": "string", "maxLength": 32, "pattern": ID_PATTERN}, "maxItems": 8},
                    "content": {"type": "string", "maxLength": 65536, "description": "The candidate's full text, as it would be published"},
                    "bodies": {"type": "array", "items": {"type": "string", "maxLength": 64, "pattern": ID_PATTERN}, "description": "Ids of visible skills whose full text and `missing` to return"}
                },
                "required": ["id", "description", "content"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}
