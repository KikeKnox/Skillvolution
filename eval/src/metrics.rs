//! Metrics for comparing what a system suggests with the agreed gold sets.

use crate::data::{Gold, Query};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Cut-off of Recall@k and Completeness@k: the most the prompt hook ever suggests.
const K: usize = 3;
const NDCG_DEPTH: usize = 10;
const ECE_BINS: usize = 10;
const BOOTSTRAP_RESAMPLES: usize = 1000;
const BOOTSTRAP_SEED: u64 = 20261208;

/// What a system suggested for one query, best first. `scores` (confidences in 0..1, one
/// per id) is only needed for ECE.
#[derive(Debug, Clone, Serialize)]
pub struct Prediction {
    pub qid: String,
    pub ids: Vec<String>,
    pub scores: Option<Vec<f32>>,
}

/// Metrics over the positive queries of one split.
#[derive(Debug, Default, Serialize)]
pub struct Column {
    pub n: usize,
    pub exact: f64,
    pub recall: f64,
    pub ndcg: f64,
    pub completeness: f64,
}

/// Negatives belong to neither split, so their false positives are reported once.
#[derive(Debug, Default, Serialize)]
pub struct Negatives {
    pub n: usize,
    pub fp_rate: f64,
    pub n_es: usize,
    pub fp_rate_es: f64,
}

/// One language's queries (`en`, `es`, `mix`): the exact-set rate over all of them,
/// negatives included, the false positives among its negatives, and over its positives
/// the recall of every suggestion (no top-k cut: extra suggestions cost nothing, the
/// model picks) and the share with every gold item suggested.
#[derive(Debug, Default, Serialize)]
pub struct Language {
    pub n: usize,
    pub exact: f64,
    pub negatives: usize,
    pub fp_rate: f64,
    pub positives: usize,
    pub recall: f64,
    pub complete: f64,
}

/// Per-query scores of one language, averaged into its `Language`.
#[derive(Default)]
struct LanguageRows {
    exact: Vec<f64>,
    false_positives: Vec<f64>,
    recall: Vec<f64>,
    complete: Vec<f64>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub seen: Column,
    pub unseen: Column,
    pub negatives: Negatives,
    /// Exact-set accuracy over every non-disputed query, negatives included.
    pub exact_all: f64,
    /// Queries without agreed gold, left out of everything else.
    pub disputed: usize,
    pub ece: Option<f64>,
    pub languages: BTreeMap<String, Language>,
}

/// A query is "unseen" when any of its gold items is; queries without gold items are negatives.
pub fn report(
    gold: &Gold,
    preds: &[Prediction],
    queries: &[Query],
    unseen: &BTreeSet<String>,
) -> Report {
    let preds = by_qid(preds);
    let (mut seen, mut unseen_rows) = (Vec::new(), Vec::new());
    let (mut negatives, mut negatives_es) = (Vec::new(), Vec::new());
    let (mut exact, mut disputed) = (Vec::new(), 0);
    let mut calibration = Vec::new();
    let mut languages: BTreeMap<&str, LanguageRows> = BTreeMap::new();

    for q in queries {
        let Some(entry) = gold.get(&q.qid) else {
            continue;
        };
        let Some(gold_ids) = &entry.gold else {
            disputed += 1;
            continue;
        };
        let pred = preds.get(q.qid.as_str()).copied();
        let ids = pred.map_or(&[][..], |p| &p.ids);
        let language = languages.entry(q.lang.as_str()).or_default();
        exact.push(exact_match(gold_ids, ids));
        language.exact.push(exact_match(gold_ids, ids));
        if let Some(scores) = pred.and_then(|p| p.scores.as_ref()) {
            calibration.extend(
                scores
                    .iter()
                    .zip(ids)
                    .map(|(score, id)| (*score, gold_ids.contains(id))),
            );
        }
        if gold_ids.is_empty() {
            let false_positive = f64::from(!ids.is_empty());
            negatives.push(false_positive);
            language.false_positives.push(false_positive);
            if q.lang == "es" {
                negatives_es.push(false_positive);
            }
        } else {
            let found = gold_ids.iter().filter(|id| ids.contains(id)).count();
            language.recall.push(found as f64 / gold_ids.len() as f64);
            language.complete.push(f64::from(found == gold_ids.len()));
            let row = rank_row(gold_ids, ids);
            if gold_ids.iter().any(|id| unseen.contains(id)) {
                unseen_rows.push(row);
            } else {
                seen.push(row);
            }
        }
    }

    Report {
        seen: column(&seen),
        unseen: column(&unseen_rows),
        negatives: Negatives {
            n: negatives.len(),
            fp_rate: mean(&negatives),
            n_es: negatives_es.len(),
            fp_rate_es: mean(&negatives_es),
        },
        exact_all: mean(&exact),
        disputed,
        ece: (!calibration.is_empty()).then(|| ece(&calibration)),
        languages: languages
            .into_iter()
            .map(|(lang, rows)| {
                let row = Language {
                    n: rows.exact.len(),
                    exact: mean(&rows.exact),
                    negatives: rows.false_positives.len(),
                    fp_rate: mean(&rows.false_positives),
                    positives: rows.recall.len(),
                    recall: mean(&rows.recall),
                    complete: mean(&rows.complete),
                };
                (lang.to_owned(), row)
            })
            .collect(),
    }
}

/// Exact-set score (1.0 or 0.0) of every prediction whose query has agreed gold, in the
/// order of `preds`. Two systems that predicted the same queries in the same order get
/// vectors that line up for `paired_bootstrap`.
pub fn exact_vector(gold: &Gold, preds: &[Prediction]) -> Vec<f64> {
    preds
        .iter()
        .filter_map(|p| Some((p, gold.get(&p.qid)?.gold.as_ref()?)))
        .map(|(p, gold_ids)| exact_match(gold_ids, &p.ids))
        .collect()
}

/// Expected calibration error over `(confidence, was_correct)` pairs, in 10 equal bins.
pub fn ece(samples: &[(f32, bool)]) -> f64 {
    let mut bins = [(0usize, 0.0f64, 0usize); ECE_BINS]; // count, confidence sum, hits
    for &(confidence, correct) in samples {
        let bin = ((confidence * ECE_BINS as f32) as usize).min(ECE_BINS - 1);
        bins[bin].0 += 1;
        bins[bin].1 += f64::from(confidence);
        bins[bin].2 += usize::from(correct);
    }
    bins.iter()
        .filter(|(count, ..)| *count > 0)
        .map(|&(count, confidence_sum, hits)| {
            let n = count as f64;
            n * (hits as f64 / n - confidence_sum / n).abs()
        })
        .sum::<f64>()
        / samples.len() as f64
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Diff {
    pub mean: f64,
    pub low: f64,
    pub high: f64,
}

/// Mean of `a - b` with its 95 % percentile interval from 1000 paired resamples. The seed
/// is fixed, so the same inputs always give the same interval.
pub fn paired_bootstrap(a: &[f64], b: &[f64]) -> Diff {
    assert_eq!(a.len(), b.len(), "paired samples must have the same length");
    let diffs: Vec<f64> = a.iter().zip(b).map(|(x, y)| x - y).collect();
    let mut state = BOOTSTRAP_SEED;
    let mut means: Vec<f64> = (0..BOOTSTRAP_RESAMPLES)
        .map(|_| {
            let sum: f64 = (0..diffs.len())
                .map(|_| diffs[(splitmix64(&mut state) % diffs.len() as u64) as usize])
                .sum();
            sum / diffs.len().max(1) as f64
        })
        .collect();
    means.sort_by(f64::total_cmp);
    Diff {
        mean: mean(&diffs),
        low: means[BOOTSTRAP_RESAMPLES * 25 / 1000],
        high: means[BOOTSTRAP_RESAMPLES * 975 / 1000 - 1],
    }
}

impl Report {
    pub fn to_markdown(&self) -> String {
        let pct = |x: f64| format!("{:.1} %", x * 100.0);
        let (s, u, n) = (&self.seen, &self.unseen, &self.negatives);
        let mut out = String::from("| Metric | Seen | Unseen | Negatives |\n|---|---|---|---|\n");
        let mut row = |name: &str, seen: String, unseen: String, negatives: String| {
            out.push_str(&format!("| {name} | {seen} | {unseen} | {negatives} |\n"));
        };
        row("Queries", s.n.to_string(), u.n.to_string(), n.n.to_string());
        row("Exact set", pct(s.exact), pct(u.exact), "-".into());
        row(
            &format!("Recall@{K}"),
            pct(s.recall),
            pct(u.recall),
            "-".into(),
        );
        row(
            &format!("nDCG@{NDCG_DEPTH}"),
            format!("{:.3}", s.ndcg),
            format!("{:.3}", u.ndcg),
            "-".into(),
        );
        row(
            &format!("Completeness@{K}"),
            pct(s.completeness),
            pct(u.completeness),
            "-".into(),
        );
        row("False positives", "-".into(), "-".into(), pct(n.fp_rate));
        row(
            &format!("False positives (es, n={})", n.n_es),
            "-".into(),
            "-".into(),
            pct(n.fp_rate_es),
        );
        out.push_str(&format!(
            "\nExact set over all queries: {}. Disputed queries left out: {}.",
            pct(self.exact_all),
            self.disputed
        ));
        if let Some(ece) = self.ece {
            out.push_str(&format!(" ECE: {ece:.3}."));
        }
        out.push_str(
            "\n\n| Language | Queries | Exact set | Negatives | False positives | Positives | Recall | All gold suggested |\n|---|---|---|---|---|---|---|---|\n",
        );
        for (lang, l) in &self.languages {
            out.push_str(&format!(
                "| {lang} | {} | {} | {} | {} | {} | {} | {} |\n",
                l.n,
                pct(l.exact),
                l.negatives,
                pct(l.fp_rate),
                l.positives,
                pct(l.recall),
                pct(l.complete)
            ));
        }
        out
    }
}

/// Per-query ranking numbers of one positive query.
struct RankRow {
    exact: f64,
    recall: f64,
    ndcg: f64,
    complete: f64,
}

fn rank_row(gold: &[String], ids: &[String]) -> RankRow {
    let top: BTreeSet<&String> = ids.iter().take(K).collect();
    let found = gold.iter().filter(|id| top.contains(id)).count();
    let gains: f64 = ids
        .iter()
        .take(NDCG_DEPTH)
        .enumerate()
        .filter(|(_, id)| gold.contains(id))
        .map(|(rank, _)| discount(rank))
        .sum();
    let ideal: f64 = (0..gold.len().min(NDCG_DEPTH)).map(discount).sum();
    RankRow {
        exact: exact_match(gold, ids),
        recall: found as f64 / gold.len() as f64,
        ndcg: gains / ideal,
        complete: f64::from(found == gold.len()),
    }
}

fn discount(rank: usize) -> f64 {
    1.0 / (rank as f64 + 2.0).log2()
}

fn column(rows: &[RankRow]) -> Column {
    let avg = |value: fn(&RankRow) -> f64| mean(&rows.iter().map(value).collect::<Vec<_>>());
    Column {
        n: rows.len(),
        exact: avg(|r| r.exact),
        recall: avg(|r| r.recall),
        ndcg: avg(|r| r.ndcg),
        completeness: avg(|r| r.complete),
    }
}

fn exact_match(gold: &[String], ids: &[String]) -> f64 {
    let (gold, ids): (BTreeSet<_>, BTreeSet<_>) = (gold.iter().collect(), ids.iter().collect());
    f64::from(gold == ids)
}

fn by_qid(preds: &[Prediction]) -> BTreeMap<&str, &Prediction> {
    preds.iter().map(|p| (p.qid.as_str(), p)).collect()
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

/// One step of the splitmix64 generator: deterministic pseudo-random numbers, no crate.
pub fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
