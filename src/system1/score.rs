//! What the MCP search and the prompt hook share around a System 1 score: which skills the
//! daemon scores, and which of its scores are matches.

use crate::vault::{SkillMetadata, Vault};
use anyhow::Result;
use skillvolution_system1::protocol::{ItemRef, THRESHOLD, shown_score};

/// The lexical search's query limit, which a long description is cut to before it is searched.
pub(crate) const LEXICAL_QUERY_BYTES: usize = 512;
/// With more visible skills than this, only the best lexical matches are scored.
const MAX_CANDIDATES: usize = 2000;
const LEXICAL_CANDIDATES: i64 = 200;

/// The skills visible from `project` that System 1 scores for `query`: all of them, or, with
/// more than `MAX_CANDIDATES`, the best `LEXICAL_CANDIDATES` lexical matches.
pub fn visible_skills(
    vault: &Vault,
    project: Option<&str>,
    query: &str,
) -> Result<Vec<SkillMetadata>> {
    let visible = vault.all_visible(project, "skill")?;
    if visible.len() <= MAX_CANDIDATES {
        return Ok(visible);
    }
    let query = cut(query, LEXICAL_QUERY_BYTES);
    let mut best = Vec::new();
    while (best.len() as i64) < LEXICAL_CANDIDATES {
        let page = vault.search(query, project, 100, best.len() as i64)?;
        let has_more = page.has_more;
        best.extend(page.skills);
        if !has_more {
            break;
        }
    }
    Ok(best)
}

/// What the daemon scores for each of `entries`: its id and version. The daemon reads the
/// vectors from the vault, so no text travels.
pub fn items(entries: &[SkillMetadata]) -> Vec<ItemRef> {
    entries
        .iter()
        .map(|entry| ItemRef {
            id: entry.id.clone(),
            version: entry.version,
        })
        .collect()
}

/// `(id, score)` for the `scores` at or above `THRESHOLD`, rounded as the tools show them,
/// best first, ties by id.
pub fn matches(scores: Vec<(String, f32)>) -> Vec<(String, f64)> {
    let mut matches: Vec<(String, f64)> = scores
        .into_iter()
        .map(|(id, score)| (id, shown_score(score)))
        .filter(|(_, score)| *score >= THRESHOLD)
        .collect();
    matches.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    matches
}

/// `text` cut to at most `max_bytes`, at a character boundary.
pub(crate) fn cut(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
