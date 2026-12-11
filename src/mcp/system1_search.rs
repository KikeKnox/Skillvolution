//! `search_skills` and `search_agents` when System 1 was enabled at MCP start: score every
//! visible item against the query with the daemon, keep those at or above `THRESHOLD`, and
//! fall back to the lexical search whenever the daemon cannot answer.

use super::tools::SYSTEM1_QUERY_CHARS;
use super::{SearchArgs, Server};
use crate::hook;
use crate::mcp_agents;
use crate::system1::score::{self, LEXICAL_QUERY_BYTES, cut};
use crate::system1::{self, ANSWER_TIME, Client, POLL, Scored};
use crate::vault::{Event, SkillMetadata};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use skillvolution_system1::protocol::{ItemRef, Kind};
use std::collections::HashMap;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Connects to the daemon, starting it if needed; `None` when it does not come up in time.
pub(super) fn connect(vault: &Path) -> Option<Client> {
    Client::connect_or_spawn(vault, system1::waits().ok()?.search).ok()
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
        let Ok(waits) = system1::waits() else {
            return Ok(None);
        };
        let deadline = Instant::now() + waits.search;
        if !self.system1_ready(deadline) {
            return Ok(None);
        }
        let visible = score::visible_skills(&self.vault, self.project.as_deref(), &args.query)?;
        let items = score::items(&visible);
        let Some(scores) = self.system1_scores(&args.query, &items, Kind::Skill, deadline) else {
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
        let Ok(waits) = system1::waits() else {
            return Ok(None);
        };
        let deadline = Instant::now() + waits.search;
        if !self.system1_ready(deadline) {
            return Ok(None);
        }
        let visible = self.vault.all_visible(self.project.as_deref(), "agent")?;
        let items = score::items(&visible);
        let Some(scores) = self.system1_scores(&args.query, &items, Kind::Agent, deadline) else {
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
        // Never the query: it is a description of the user's work.
        let data = json!({"total": page.total, "ids": ids, "engine": "lexical"});
        self.log(Event::new("search").data(data));
        let mut value = serde_json::to_value(page)?;
        value["engine"] = json!("lexical");
        Ok(value)
    }

    /// Whether System 1 can score now: enabled, connected, and its model loaded, waiting for
    /// the model until `deadline`. Reads the config on every call: disabling System 1 drops
    /// the connection. Otherwise only a broken connection is dropped (the next search opens
    /// another): one to a daemon still loading is kept, so the daemon stays alive and a
    /// later search finds it ready.
    pub(super) fn system1_ready(&mut self, deadline: Instant) -> bool {
        if !system1::is_enabled() {
            self.system1 = None;
            return false;
        }
        if self.system1.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            self.system1 = self
                .vault
                .path()
                .and_then(|vault| Client::connect_or_spawn(vault, left).ok());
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

    /// `(id, score)` for the items at or above `THRESHOLD` under the head of `kind`, best first,
    /// with the score rounded to 3 decimals; `None` when System 1 cannot answer by `deadline`.
    /// Call after `system1_ready`.
    fn system1_scores(
        &mut self,
        query: &str,
        items: &[ItemRef],
        kind: Kind,
        deadline: Instant,
    ) -> Option<Vec<(String, f64)>> {
        let scores = ask_scores(
            &mut self.system1,
            self.vault.path(),
            deadline,
            |client, left| client.score(query, items, kind, left),
        )?;
        Some(score::matches(scores))
    }
}

/// The scores `ask` gets from the daemon on the connection in `slot`, asking again while it
/// is still filling the vectors; `None` when it cannot answer by `deadline`. A connection that
/// breaks (the daemon died since the connection was made) is replaced once, when time is
/// left, by a new one to `vault` (starting the daemon if needed), and the same request is
/// asked again once the new daemon's model is loaded (waiting for it until `deadline`); if
/// that fails too the slot is emptied.
pub(super) fn ask_scores(
    slot: &mut Option<Client>,
    vault: Option<&Path>,
    deadline: Instant,
    mut ask: impl FnMut(&mut Client, Duration) -> Result<Scored>,
) -> Option<Vec<(String, f32)>> {
    let mut reconnected = false;
    loop {
        let client = slot.as_mut()?;
        let left = deadline.saturating_duration_since(Instant::now());
        match ask(client, left) {
            Ok(Scored::Scores(scores)) => return Some(scores),
            // The daemon is filling the vectors, for instance of a skill published a
            // moment ago: ask again while there is time.
            Ok(Scored::NotReady) if Instant::now() + POLL + ANSWER_TIME < deadline => {
                sleep(POLL);
            }
            // Lexical this time, same connection next time.
            Ok(Scored::NotReady | Scored::Refused) => return None,
            Err(_) => {
                *slot = None;
                let left = deadline.saturating_duration_since(Instant::now());
                if reconnected || left <= ANSWER_TIME {
                    return None;
                }
                reconnected = true;
                *slot = Client::connect_or_spawn(vault?, left).ok();
                // A daemon just started is still loading its model, and would refuse the
                // request: wait for it as `system1_ready` does. A connection that is not
                // ready by the deadline is kept, so the daemon stays alive for the next one.
                match slot.as_mut()?.wait_ready(deadline) {
                    Ok(true) => {}
                    Ok(false) => return None,
                    Err(_) => {
                        *slot = None;
                        return None;
                    }
                }
            }
        }
    }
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
