//! `search_skills` and `search_agents` when System 1 was enabled at MCP start: score every
//! visible item against the query with the daemon, keep those at or above `THRESHOLD`, and
//! fall back to the lexical search whenever the daemon cannot answer.

use super::tools::SYSTEM1_QUERY_CHARS;
use super::{SearchArgs, Server};
use crate::hook;
use crate::mcp_agents;
use crate::system1::{self, Client};
use crate::vault::{Event, SkillMetadata, SkillView, search_query_for_event};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use skillvolution_system1::protocol::ItemRef;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The lowest score that counts as a match.
const THRESHOLD: f64 = 0.700;
/// How long a search waits for the daemon (connecting and scoring) before going lexical.
const TIMEOUT: Duration = Duration::from_secs(2);
/// The lexical search's query limit, which the fallback cuts a long description to.
const LEXICAL_QUERY_BYTES: usize = 512;
/// How much of an item's body is scored with its description and tags.
const BODY_CHARS: usize = 2000;
/// With more visible skills than this, only the best lexical matches are scored.
const MAX_CANDIDATES: usize = 2000;
const LEXICAL_CANDIDATES: i64 = 200;

/// Connects to the daemon, starting it if needed; `None` when it does not come up in time.
pub(super) fn connect() -> Option<Client> {
    Client::connect_or_spawn(TIMEOUT).ok()
}

impl Server {
    pub(super) fn search_skills(&mut self, args: &SearchArgs) -> Result<Value> {
        let ranked_by_model = self.system1_at_start && !args.query.trim().is_empty();
        if self.system1_at_start {
            check_long_query(&args.query)?;
        }
        if ranked_by_model && let Some(page) = self.skills_by_system1(args)? {
            return Ok(page);
        }
        self.skills_lexical(args, ranked_by_model)
    }

    pub(super) fn search_agents(&mut self, args: &SearchArgs) -> Result<Value> {
        let query = args.query.as_str();
        if !self.system1_at_start {
            return mcp_agents::search(
                &self.vault,
                &self.agent_scope(),
                query,
                args.limit,
                args.offset,
            );
        }
        check_long_query(query)?;
        if !query.trim().is_empty()
            && mcp_agents::without_subagents(&self.agent_scope()).is_none()
            && let Some(page) = self.agents_by_system1(args)?
        {
            return Ok(page);
        }
        mcp_agents::search(
            &self.vault,
            &self.agent_scope(),
            cut(query, LEXICAL_QUERY_BYTES),
            args.limit,
            args.offset,
        )
    }

    /// The skills System 1 scores at or above `THRESHOLD`, or `None` to search lexically.
    fn skills_by_system1(&mut self, args: &SearchArgs) -> Result<Option<Value>> {
        let (limit, offset) = page_bounds(args.limit, args.offset)?;
        let deadline = Instant::now() + TIMEOUT;
        if !self.system1_ready(deadline) {
            return Ok(None);
        }
        let project = self.project.as_deref();
        let visible = self.vault.all_visible(project, "skill")?;
        let visible = if visible.len() > MAX_CANDIDATES {
            self.best_lexical_skills(&args.query)?
        } else {
            visible
        };
        let items = self.items_of(visible.iter());
        let Some(scores) = self.system1_scores(&args.query, &items, deadline) else {
            return Ok(None);
        };
        let mut by_id: HashMap<String, SkillMetadata> = visible
            .into_iter()
            .map(|skill| (skill.id.clone(), skill))
            .collect();
        let total = scores.len();
        let skills: Vec<Value> = scores
            .into_iter()
            .skip(offset)
            .take(limit)
            .filter_map(|(id, score)| {
                let mut skill = serde_json::to_value(by_id.remove(&id)?).ok()?;
                skill["score"] = json!(score);
                Some(skill)
            })
            .collect();
        let ids: Vec<&str> = skills.iter().filter_map(|s| s["id"].as_str()).collect();
        // Never the query: it is a description of the user's work.
        self.log(
            Event::new("search").data(json!({"engine": "system1", "total": total, "ids": ids})),
        );
        Ok(Some(json!({
            "skills": skills,
            "total": total,
            "has_more": offset + skills.len() < total,
            "engine": "system1",
        })))
    }

    /// The vault agents System 1 scores at or above `THRESHOLD`, or `None` to search lexically.
    fn agents_by_system1(&mut self, args: &SearchArgs) -> Result<Option<Value>> {
        let deadline = Instant::now() + TIMEOUT;
        if !self.system1_ready(deadline) {
            return Ok(None);
        }
        let visible = self.vault.all_visible(self.project.as_deref(), "agent")?;
        let items = self.items_of(visible.iter());
        let Some(scores) = self.system1_scores(&args.query, &items, deadline) else {
            return Ok(None);
        };
        mcp_agents::search_scored(
            &self.vault,
            &self.agent_scope(),
            &scores,
            args.limit,
            args.offset,
        )
        .map(Some)
    }

    /// Today's search, plus `engine`. When System 1 was enabled but could not answer, the
    /// agent wrote a long description: cut it, keep only what `relevant_skills` accepts, and
    /// leave it out of the event.
    fn skills_lexical(&self, args: &SearchArgs, gated: bool) -> Result<Value> {
        let project = self.project.as_deref();
        let query = if gated {
            cut(&args.query, LEXICAL_QUERY_BYTES)
        } else {
            &args.query
        };
        let page = if gated {
            let (limit, offset) = page_bounds(args.limit, args.offset)?;
            let hits = hook::relevant_skills(&self.vault, project, query)?;
            let total = hits.len();
            let skills: Vec<_> = hits.into_iter().skip(offset).take(limit).collect();
            crate::vault::SearchPage {
                has_more: offset + skills.len() < total,
                skills,
                total: total as i64,
            }
        } else {
            self.vault.search(query, project, args.limit, args.offset)?
        };
        let ids: Vec<&str> = page.skills.iter().map(|skill| skill.id.as_str()).collect();
        // A server started with System 1 asked for a description of the user's work: never
        // stored, whichever engine answered.
        let data = if self.system1_at_start {
            json!({"total": page.total, "ids": ids, "engine": "lexical"})
        } else {
            json!({
                "query": search_query_for_event(query),
                "total": page.total,
                "ids": ids,
                "engine": "lexical",
            })
        };
        self.log(Event::new("search").data(data));
        let mut value = serde_json::to_value(page)?;
        value["engine"] = json!("lexical");
        Ok(value)
    }

    fn best_lexical_skills(&self, query: &str) -> Result<Vec<SkillMetadata>> {
        let query = cut(query, LEXICAL_QUERY_BYTES);
        let mut best = Vec::new();
        while (best.len() as i64) < LEXICAL_CANDIDATES {
            let page = self
                .vault
                .search(query, self.project.as_deref(), 100, best.len() as i64)?;
            let has_more = page.has_more;
            best.extend(page.skills);
            if !has_more {
                break;
            }
        }
        Ok(best)
    }

    /// What the daemon scores for each of `entries`: its text and the hash of that text. An
    /// entry that can no longer be read (deprecated since the listing) is left out.
    fn items_of<'a>(
        &self,
        entries: impl Iterator<Item = &'a SkillMetadata>,
    ) -> Vec<(ItemRef, String)> {
        entries
            .filter_map(|entry| {
                let view = self
                    .vault
                    .get(&entry.id, Some(entry.version), self.project.as_deref())
                    .ok()?;
                Some(item_of(&view))
            })
            .collect()
    }

    /// Whether System 1 can score now: enabled, connected, and its model loaded, waiting for
    /// the model until `deadline`. Reads the config on every call: disabling System 1 drops
    /// the connection. Otherwise only a broken connection is dropped (the next search opens
    /// another): one to a daemon still loading is kept, so the daemon stays alive and a
    /// later search finds it ready.
    fn system1_ready(&mut self, deadline: Instant) -> bool {
        if !system1::is_enabled() {
            self.system1 = None;
            return false;
        }
        if self.system1.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            self.system1 = Client::connect_or_spawn(left).ok();
        }
        let Some(client) = self.system1.as_mut() else {
            return false;
        };
        match client.wait_ready(deadline) {
            Ok(ready) => ready,
            Err(_) => {
                self.system1 = None;
                false
            }
        }
    }

    /// `(id, score)` for the items at or above `THRESHOLD`, best first, with the score
    /// rounded to 3 decimals; `None` when System 1 cannot answer by `deadline`. Call after
    /// `system1_ready`.
    fn system1_scores(
        &mut self,
        query: &str,
        items: &[(ItemRef, String)],
        deadline: Instant,
    ) -> Option<Vec<(String, f64)>> {
        let client = self.system1.as_mut()?;
        let left = deadline.saturating_duration_since(Instant::now());
        let scores = match client.score(query, items, left) {
            Ok(Some(scores)) => scores,
            // The daemon cannot score yet, for instance while it embeds the texts another
            // search sent: lexical this time, same connection next time.
            Ok(None) => return None,
            Err(_) => {
                self.system1 = None;
                return None;
            }
        };
        let mut matches: Vec<(String, f64)> = scores
            .into_iter()
            .map(|(id, score)| (id, (f64::from(score) * 1000.0).round() / 1000.0))
            .filter(|(_, score)| *score >= THRESHOLD)
            .collect();
        matches.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Some(matches)
    }
}

/// The reference and the scored text of an item: its description, its tags, and the start
/// of its body. The hash is the text's, so an edited item is scored again.
fn item_of(view: &SkillView) -> (ItemRef, String) {
    let body: String = view.content.chars().take(BODY_CHARS).collect();
    let text = format!("{}\n{}\n{}", view.description, view.tags.join(" "), body);
    let reference = ItemRef {
        id: view.id.clone(),
        version: view.version,
        hash: format!("{:x}", Sha256::digest(text.as_bytes())),
    };
    (reference, text)
}

fn check_long_query(query: &str) -> Result<()> {
    ensure!(
        query.chars().count() <= SYSTEM1_QUERY_CHARS && !query.contains('\0'),
        "query must be at most {SYSTEM1_QUERY_CHARS} characters without NUL"
    );
    Ok(())
}

fn page_bounds(limit: i64, offset: i64) -> Result<(usize, usize)> {
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    ensure!(offset >= 0, "offset must be nonnegative");
    Ok((limit as usize, offset as usize))
}

/// `text` cut to at most `max_bytes`, at a character boundary.
fn cut(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
