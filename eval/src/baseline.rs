//! The two lexical baselines System 1 has to beat: the prompt hook's gate and plain BM25
//! with a score cutoff tuned on the calibration set.
//!
//! Only skills take part. Built-in agents are left out of the evaluation, and agent
//! search is a word match on agent ids with no ranking, so it adds nothing here.

use crate::{
    data::{Gold, Query, load_gold, load_queries, load_unseen},
    items::{Item, load_items},
    metrics::{Diff, Prediction, Report, exact_vector, paired_bootstrap, report},
};
use anyhow::{Context, Result};
use serde::Serialize;
use skillvolution::{
    hook::relevant_skills,
    vault::{Proposal, Vault},
};
use std::{fs, path::Path};

/// BM25 results kept per query: nDCG looks at the top 10.
const SEARCH_LIMIT: i64 = 10;
/// `Vault::search` refuses longer queries.
const MAX_QUERY_BYTES: usize = 512;

#[derive(Serialize)]
pub struct Baseline {
    pub set: String,
    /// BM25 score below which a hit is dropped, tuned on the calibration set.
    pub cutoff: f32,
    pub hook: Report,
    pub bm25: Report,
    /// Exact-set accuracy of the BM25 variant minus the hook's.
    pub bm25_minus_hook: Diff,
}

/// What each lexical variant suggested for the queries of a set.
pub struct Predictions {
    pub cutoff: f32,
    pub hook: Vec<Prediction>,
    pub bm25: Vec<Prediction>,
}

/// Runs both variants on `set` (`test` or `calibration`) from the files in `data_dir`.
pub fn predict(data_dir: &Path, set: &str) -> Result<Predictions> {
    let items: Vec<Item> = load_items(&data_dir.join("items.json"))?
        .into_iter()
        .filter(|item| !item.builtin)
        .collect();
    let gold = load_gold(&data_dir.join("gold.v1.json"))?;
    let calibration = load_queries(&data_dir.join("calibration.v1.jsonl"))?;
    let queries = load_queries(&data_dir.join(format!("{set}.v1.jsonl")))?;

    let dir = tempfile::tempdir()?;
    let vault = vault_with(&dir.path().join("skills.db"), &items)?;

    let cutoff = tune_cutoff(&gold, &search_hits(&vault, &calibration)?);
    Ok(Predictions {
        cutoff,
        hook: hook_predictions(&vault, &queries)?,
        bm25: apply_cutoff(search_hits(&vault, &queries)?, cutoff),
    })
}

/// Measures both variants on `set` and writes `baseline.v1.json` in `data_dir`.
pub fn run(data_dir: &Path, set: &str) -> Result<Baseline> {
    let unseen = load_unseen(&data_dir.join("split.json"))?;
    let gold = load_gold(&data_dir.join("gold.v1.json"))?;
    let queries = load_queries(&data_dir.join(format!("{set}.v1.jsonl")))?;
    let Predictions { cutoff, hook, bm25 } = predict(data_dir, set)?;
    let baseline = Baseline {
        set: set.to_owned(),
        cutoff,
        hook: report(&gold, &hook, &queries, &unseen),
        bm25: report(&gold, &bm25, &queries, &unseen),
        bm25_minus_hook: paired_bootstrap(&exact_vector(&gold, &bm25), &exact_vector(&gold, &hook)),
    };
    let out = data_dir.join("baseline.v1.json");
    fs::write(&out, serde_json::to_string_pretty(&baseline)?)
        .with_context(|| format!("write {}", out.display()))?;
    Ok(baseline)
}

impl Baseline {
    pub fn to_markdown(&self) -> String {
        let d = &self.bm25_minus_hook;
        format!(
            "## Hook gate ({})\n\n{}\n## BM25, cutoff {:.3} ({})\n\n{}\nExact set, BM25 minus hook: {:+.1} points (95 % interval {:+.1} to {:+.1}).\n",
            self.set,
            self.hook.to_markdown(),
            self.cutoff,
            self.set,
            self.bm25.to_markdown(),
            d.mean * 100.0,
            d.low * 100.0,
            d.high * 100.0,
        )
    }
}

/// Headings the vault requires of a skill. Some older vault items lack them, so
/// `vault_with` appends these after the original body: the words are in every skill, so
/// they do not move BM25 rankings.
const REQUIRED_SECTIONS: &str =
    "\n\n## When to use\n-\n## Procedure\n-\n## Pitfalls\n-\n## Verification\n-\n";

/// A vault at `path` holding `items` as published global skills.
fn vault_with(path: &Path, items: &[Item]) -> Result<Vault> {
    let mut vault = Vault::open(path)?;
    for item in items {
        let publish = |vault: &mut Vault, content: &str| {
            vault.propose(&Proposal {
                id: &item.id,
                description: &item.description,
                tags: &item.tags,
                content,
                evidence: "Observed / Tried / Result",
                expected_version: 0,
                scope: None,
                verdict: "keep global",
                verdict_reason: "Imported for the evaluation",
                replaces_proven: false,
            })
        };
        if publish(&mut vault, &item.content).is_err() {
            eprintln!("{}: padded with the required headings", item.id);
            let padded = format!("{}{REQUIRED_SECTIONS}", item.content);
            publish(&mut vault, &padded).with_context(|| format!("import {}", item.id))?;
        }
    }
    Ok(vault)
}

/// What the lexical relevance gate (once the prompt hook's) returns for each query.
fn hook_predictions(vault: &Vault, queries: &[Query]) -> Result<Vec<Prediction>> {
    queries
        .iter()
        .map(|q| {
            let skills = relevant_skills(vault, None, &q.query)?;
            Ok(Prediction {
                qid: q.qid.clone(),
                ids: skills.into_iter().map(|s| s.id).collect(),
                scores: None,
            })
        })
        .collect()
}

/// The raw BM25 hits of each query, best first, with their scores.
fn search_hits(vault: &Vault, queries: &[Query]) -> Result<Vec<Prediction>> {
    queries
        .iter()
        .map(|q| {
            let page = vault.search(truncate(&q.query), None, SEARCH_LIMIT, 0)?;
            Ok(Prediction {
                qid: q.qid.clone(),
                scores: Some(page.skills.iter().map(|s| s.score as f32).collect()),
                ids: page.skills.into_iter().map(|s| s.id).collect(),
            })
        })
        .collect()
}

fn truncate(query: &str) -> &str {
    let mut end = query.len().min(MAX_QUERY_BYTES);
    while !query.is_char_boundary(end) {
        end -= 1;
    }
    &query[..end]
}

/// Keeps the hits scoring at least `cutoff`. The scores go away: BM25 scores are not
/// confidences, so ECE does not apply.
fn apply_cutoff(hits: Vec<Prediction>, cutoff: f32) -> Vec<Prediction> {
    hits.into_iter()
        .map(|hit| {
            let scores = hit.scores.unwrap_or_default();
            let keep = scores.iter().take_while(|s| **s >= cutoff).count();
            Prediction {
                qid: hit.qid,
                ids: hit.ids.into_iter().take(keep).collect(),
                scores: None,
            }
        })
        .collect()
}

/// The cutoff, among the scores seen plus one that drops everything, that gives the
/// best exact-set accuracy on `hits`; the lowest one on a tie.
fn tune_cutoff(gold: &Gold, hits: &[Prediction]) -> f32 {
    let mut candidates: Vec<f32> = hits
        .iter()
        .flat_map(|hit| hit.scores.iter().flatten().copied())
        .collect();
    candidates.push(f32::MAX);
    candidates.sort_by(f32::total_cmp);
    candidates.dedup();
    let mut best = (f64::NEG_INFINITY, f32::MAX);
    for cutoff in candidates {
        let accuracy = mean_exact(gold, &apply_cutoff(hits.to_vec(), cutoff));
        if accuracy > best.0 {
            best = (accuracy, cutoff);
        }
    }
    best.1
}

fn mean_exact(gold: &Gold, preds: &[Prediction]) -> f64 {
    let exact = exact_vector(gold, preds);
    exact.iter().sum::<f64>() / exact.len().max(1) as f64
}
