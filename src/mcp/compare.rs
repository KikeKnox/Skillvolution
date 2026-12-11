//! `compare_candidate` and the publish-time check: which vault entries resemble a candidate
//! lesson, and what the candidate would lose against an existing skill. Nothing of the
//! candidate is stored: not by the tool, not in its event.

use super::system1_search::ask_scores;
use super::{PublishArgs, Server};
use crate::hook;
use crate::mcp_agents;
use crate::system1::score::{LEXICAL_QUERY_BYTES, cut, items, visible_skills};
use crate::system1::{self, Client};
use crate::vault::{Event, Vault, validate_id};
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use skillvolution_system1::protocol::{ItemRef, Kind, SIMILAR_THRESHOLD, item_texts, shown_score};
use std::collections::HashMap;
use std::time::Instant;

/// The limits `publish_skill` states for its fields.
const MAX_DESCRIPTION_BYTES: usize = 280;
const MAX_CONTENT_BYTES: usize = 65_536;
const MAX_TAGS: usize = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompareArgs {
    #[serde(default = "default_kind")]
    kind: String,
    id: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    content: String,
    #[serde(default)]
    bodies: Vec<String>,
}

fn default_kind() -> String {
    "skill".to_owned()
}

/// A candidate lesson, as the comparison reads it.
pub struct Candidate<'a> {
    pub kind: Kind,
    pub id: &'a str,
    pub description: &'a str,
    pub tags: &'a [String],
    pub content: &'a str,
}

/// A vault entry that resembles the candidate; `similarity` only when System 1 scored it.
pub struct Match {
    pub id: String,
    pub version: i64,
    pub description: String,
    pub similarity: Option<f64>,
}

/// The engine that answered and its matches, best first.
pub struct Resemblance {
    pub engine: &'static str,
    pub matches: Vec<Match>,
}

fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Skill => "skill",
        Kind::Agent => "agent",
    }
}

/// The vault entries of the candidate's kind, visible from `project`, that resemble it: those
/// System 1 scores at or above `SIMILAR_THRESHOLD`, or, when `system1` (the connection, once
/// ready, and when to give up) is absent or cannot answer in time, the lexical matches of the
/// candidate's description and tags. The entry with the candidate's own id is always listed.
/// Never capped. A connection that breaks is dropped from its slot.
pub fn resembling(
    vault: &Vault,
    project: Option<&str>,
    candidate: &Candidate,
    system1: Option<(&mut Option<Client>, Instant)>,
) -> Result<Resemblance> {
    let query = format!("{} {}", candidate.description, candidate.tags.join(" "));
    let query = cut(&query, LEXICAL_QUERY_BYTES);
    let own = own_entry(vault, project, candidate);
    if let Some((slot, deadline)) = system1
        && let Some(matches) = by_system1(vault, project, candidate, &own, query, slot, deadline)?
    {
        return Ok(Resemblance {
            engine: "system1",
            matches,
        });
    }
    let mut matches: Vec<Match> = match candidate.kind {
        Kind::Skill => hook::relevant_skills(vault, project, query)?
            .into_iter()
            .map(|skill| Match {
                id: skill.id,
                version: skill.version,
                description: skill.description,
                similarity: None,
            })
            .collect(),
        Kind::Agent => mcp_agents::lexical_matches(vault, project, query)?
            .into_iter()
            .map(|agent| Match {
                id: agent.id,
                version: agent.version,
                description: agent.description,
                similarity: None,
            })
            .collect(),
    };
    if let Some(own) = own
        && !matches.iter().any(|found| found.id == own.id)
    {
        matches.push(own);
    }
    Ok(Resemblance {
        engine: "lexical",
        matches,
    })
}

/// The visible entry with the candidate's id and kind.
fn own_entry(vault: &Vault, project: Option<&str>, candidate: &Candidate) -> Option<Match> {
    let view = vault.get(candidate.id, None, project).ok()?;
    (view.kind == noun(candidate.kind)).then_some(Match {
        id: view.id,
        version: view.version,
        description: view.description,
        similarity: None,
    })
}

/// The matches System 1 finds, or `None` to compare lexically.
fn by_system1(
    vault: &Vault,
    project: Option<&str>,
    candidate: &Candidate,
    own: &Option<Match>,
    query: &str,
    slot: &mut Option<Client>,
    deadline: Instant,
) -> Result<Option<Vec<Match>>> {
    let visible = match candidate.kind {
        Kind::Skill => visible_skills(vault, project, query)?,
        Kind::Agent => vault.all_visible(project, "agent")?,
    };
    let mut items = items(&visible);
    let mut known: HashMap<String, (i64, String)> = visible
        .into_iter()
        .map(|entry| (entry.id, (entry.version, entry.description)))
        .collect();
    if let Some(own) = own
        && !known.contains_key(&own.id)
    {
        items.push(ItemRef {
            id: own.id.clone(),
            version: own.version,
        });
        known.insert(own.id.clone(), (own.version, own.description.clone()));
    }
    let texts = item_texts(candidate.description, candidate.tags, candidate.content);
    let Some(scores) = ask_scores(slot, vault.path(), deadline, |client, left| {
        client.similar(&texts, &items, left)
    }) else {
        return Ok(None);
    };
    let mut matches: Vec<Match> = scores
        .into_iter()
        .map(|(id, score)| (id, shown_score(score)))
        .filter(|(id, score)| *score >= SIMILAR_THRESHOLD || id == candidate.id)
        .filter_map(|(id, score)| {
            let (version, description) = known.remove(&id)?;
            Some(Match {
                id,
                version,
                description,
                similarity: Some(score),
            })
        })
        .collect();
    matches.sort_by(|a, b| {
        b.similarity
            .partial_cmp(&a.similarity)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(Some(matches))
}

impl Server {
    /// `resembling` over this server's vault, project and System 1 connection.
    pub(super) fn similar_entries(&mut self, candidate: &Candidate) -> Result<Resemblance> {
        let system1 = match system1::waits() {
            Ok(waits) if self.system1_at_start => {
                let deadline = Instant::now() + waits.compare;
                self.system1_ready(deadline).then_some(deadline)
            }
            _ => None,
        };
        resembling(
            &self.vault,
            self.project.as_deref(),
            candidate,
            system1.map(|deadline| (&mut self.system1, deadline)),
        )
    }

    /// `compare_candidate`: the resembling entries and, for the ids in `bodies`, their full
    /// texts with what the candidate lacks. Records no load: the caller is judging.
    pub(super) fn compare_candidate(&mut self, args: &CompareArgs) -> Result<Value> {
        let kind = match args.kind.as_str() {
            "skill" => Kind::Skill,
            "agent" => Kind::Agent,
            other => bail!("kind must be skill or agent, not {other:?}"),
        };
        validate_id(&args.id)?;
        ensure!(
            !args.description.trim().is_empty()
                && args.description.len() <= MAX_DESCRIPTION_BYTES
                && !args.content.trim().is_empty()
                && args.content.len() <= MAX_CONTENT_BYTES
                && args.tags.len() <= MAX_TAGS,
            "description must be 1..{MAX_DESCRIPTION_BYTES} bytes, content 1..{MAX_CONTENT_BYTES} bytes, and at most {MAX_TAGS} tags"
        );
        ensure!(
            ![&args.description, &args.content]
                .iter()
                .any(|text| text.contains('\0')),
            "description and content must not contain NUL"
        );
        let mut bodies = Vec::new();
        for id in &args.bodies {
            let skill = self.vault.get(id, None, self.project.as_deref())?;
            ensure!(
                skill.kind != "agent",
                "{id} is an agent: an agent's prompt is never returned by any tool"
            );
            bodies.push(json!({
                "id": skill.id,
                "version": skill.version,
                "missing": missing(&skill.content, &args.content),
                "content": skill.content,
            }));
        }
        let candidate = Candidate {
            kind,
            id: &args.id,
            description: &args.description,
            tags: &args.tags,
            content: &args.content,
        };
        let found = self.similar_entries(&candidate)?;
        // Never anything of the candidate: only which vault entries matched.
        let ids: Vec<&str> = found.matches.iter().map(|m| m.id.as_str()).collect();
        self.log(Event::new("compare").data(json!({
            "engine": found.engine,
            "kind": noun(kind),
            "ids": ids,
        })));
        let matches: Vec<Value> = found
            .matches
            .iter()
            .map(|m| {
                let mut value = json!({
                    "id": m.id,
                    "version": m.version,
                    "description": m.description,
                });
                if let Some(similarity) = m.similarity {
                    value["similarity"] = json!(similarity);
                }
                value
            })
            .collect();
        let mut result = json!({"engine": found.engine, "matches": matches});
        if !args.bodies.is_empty() {
            result["bodies"] = json!(bodies);
        }
        Ok(result)
    }

    /// Refuses a new entry (`expected_version` 0) whose best match in the vault the evaluator
    /// did not compare it with. Nothing similar, or an update, passes.
    pub(super) fn check_compared(
        &mut self,
        args: &PublishArgs,
        kind: Kind,
        compared_with: &[String],
    ) -> Result<()> {
        if args.expected_version != 0 {
            return Ok(());
        }
        let candidate = Candidate {
            kind,
            id: &args.id,
            description: &args.description,
            tags: &args.tags,
            content: &args.content,
        };
        // The candidate's own id is left to the stale-version check of the publish itself.
        let found = self.similar_entries(&candidate)?;
        // Only System 1's judgement of resemblance is enforced: the lexical engine matches
        // unrelated entries (every "Use when ..." description in a small vault).
        if found.engine != "system1" {
            return Ok(());
        }
        let Some(best) = found.matches.iter().find(|m| m.id != args.id) else {
            return Ok(());
        };
        ensure!(
            compared_with.contains(&best.id),
            "this {noun} resembles the existing {noun} {id}, which is not in compared_with: call \
             compare_candidate, let the evaluator judge the candidate against {id}, then repeat \
             this call with {id} listed in compared_with",
            noun = noun(kind),
            id = best.id,
        );
        Ok(())
    }
}

/// The commands and code of `existing` that `candidate` lacks: every inline code span and
/// every non-empty line of a fenced block that looks like a command or code (it has
/// whitespace or one of `/ . - ( = :`; a bare word such as `ts` or `Err` is noise),
/// deduplicated, in order, kept when it is not a substring of `candidate`. Compared
/// case-insensitively, with runs of whitespace collapsed and quotes ignored, so snippets
/// that differ only in quoting count as one.
pub(super) fn missing(existing: &str, candidate: &str) -> Vec<String> {
    let candidate = comparable(candidate);
    let mut seen: Vec<String> = Vec::new();
    let mut found: Vec<String> = Vec::new();
    for snippet in snippets(existing) {
        let snippet = collapse(&snippet);
        if !looks_like_code(&snippet) {
            continue;
        }
        let key = comparable(&snippet);
        if !key.is_empty() && !candidate.contains(&key) && !seen.contains(&key) {
            seen.push(key);
            found.push(snippet);
        }
    }
    found
}

fn looks_like_code(snippet: &str) -> bool {
    snippet
        .chars()
        .any(|c| c.is_whitespace() || "/.-(=:".contains(c))
}

fn comparable(text: &str) -> String {
    collapse(text)
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '`'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The inline backtick spans and fenced code lines of `text`, in order.
fn snippets(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let marker = ["```", "~~~"]
            .into_iter()
            .find(|marker| trimmed.starts_with(marker));
        match (fence, marker) {
            (None, Some(marker)) => fence = Some(marker),
            (Some(open), Some(marker)) if open == marker => fence = None,
            (Some(_), _) => found.push(trimmed.to_owned()),
            (None, None) => inline_spans(line, &mut found),
        }
    }
    found
}

/// The spans between equal-length runs of backticks in `line`.
fn inline_spans(line: &str, found: &mut Vec<String>) {
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let run = rest[start..].chars().take_while(|c| *c == '`').count();
        let after = &rest[start + run..];
        let mut from = 0;
        let mut closed = None;
        while let Some(at) = after[from..].find('`') {
            let at = from + at;
            let length = after[at..].chars().take_while(|c| *c == '`').count();
            if length == run {
                closed = Some(at);
                break;
            }
            from = at + length;
        }
        match closed {
            Some(end) => {
                found.push(after[..end].to_owned());
                rest = &after[end + run..];
            }
            None => rest = after,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::missing;

    #[test]
    fn missing_lists_dropped_spans_and_code_lines_once_in_order() {
        let existing = "Run `cargo  test` then `cargo fmt`.\n```sh\ncargo build\n\n  cargo test\n```\nAgain `cargo fmt` and ``a ` b``.";
        let candidate = "Use cargo test; also `cargo build` works";
        assert_eq!(missing(existing, candidate), ["cargo fmt", "a ` b"]);
    }

    #[test]
    fn bare_words_are_noise_and_comparison_ignores_case_and_quoting() {
        let existing = "Use `ts`, `eval` and `Err`; run `git commit -m \"x\"` and `git commit -m 'x'` and `Cargo Test`.";
        assert_eq!(
            missing(existing, "we only cargo  TEST"),
            ["git commit -m \"x\""]
        );
    }

    #[test]
    fn an_unclosed_backtick_is_not_a_span() {
        assert!(missing("a `lone tick", "").is_empty());
    }
}
