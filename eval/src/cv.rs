//! Stage 3's choice of item text and head features, by leave-one-cluster-out cross-validation
//! on the calibration set. The rules are fixed here before any result is seen: the test set
//! is never read.

use crate::{
    baseline,
    data::{Gold, Query, SplitFile, load_gold, load_queries, load_split},
    items::{Item, load_items},
    metrics::{Prediction, ece, report, splitmix64},
    system1_eval::{Granite, fit_logistic},
    variants::{self, TextVariant},
};
use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use skillvolution_system1::{
    bm25::bm25_scores,
    features::{Feature, Head, ItemSignals, feature_rows},
    protocol::shown_score,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const SEED: u64 = 20261209;
const VARIANTS: [TextVariant; 4] = [
    TextVariant::T0,
    TextVariant::T1,
    TextVariant::T2,
    TextVariant::T3,
];
/// The features forward selection may add to `Cos`, in the order it tries them.
const CANDIDATES: [Feature; 4] = [
    Feature::GapBest,
    Feature::Margin,
    Feature::CosMean,
    Feature::Bm25Rel,
];
/// Most false positives on negatives a configuration may have.
const MAX_FP: f64 = 0.05;
/// The top of the threshold grid: where a discarded configuration is measured.
const STRICTEST: f64 = 0.95;
/// Least gain, in points of `exact_all`, that justifies a less simple configuration.
const MIN_GAIN_POINTS: f64 = 1.0;
/// The drop-half check: most points of `exact_all` lost, and highest full-pool ECE.
const DROP_HALF_MAX_LOSS_POINTS: f64 = 3.0;
const MAX_ECE: f64 = 0.10;
/// Step C is needed unless the head beats the hook on positives by this many points.
const STEP_C_GAIN_POINTS: f64 = 12.0;

/// The fold of each scored query, and the positives left out with the reason.
#[derive(Debug, PartialEq)]
pub struct Folds {
    pub of: BTreeMap<String, usize>,
    pub count: usize,
    pub excluded: Vec<(String, &'static str)>,
}

/// One fold per cluster without unseen items. A positive goes with the cluster of its gold;
/// negatives are dealt round the folds in a seeded order; disputed queries get none. The
/// result depends on the data and `seed`, never on the order of `queries`.
pub fn folds(split: &SplitFile, gold: &Gold, queries: &[Query], seed: u64) -> Folds {
    let seen_clusters: Vec<&Vec<String>> = split
        .clusters
        .iter()
        .filter(|ids| ids.iter().all(|id| !split.unseen.contains(id)))
        .collect();
    let cluster_of: BTreeMap<&str, usize> = seen_clusters
        .iter()
        .enumerate()
        .flat_map(|(fold, ids)| ids.iter().map(move |id| (id.as_str(), fold)))
        .collect();

    let (mut of, mut excluded, mut negatives) = (BTreeMap::new(), Vec::new(), Vec::new());
    for query in queries {
        let gold_ids = match gold.get(&query.qid).and_then(|e| e.gold.as_ref()) {
            None => continue,
            Some(ids) if ids.is_empty() => {
                negatives.push(query.qid.clone());
                continue;
            }
            Some(ids) => ids,
        };
        if gold_ids.iter().any(|id| split.unseen.contains(id)) {
            excluded.push((query.qid.clone(), "gold has an unseen item"));
            continue;
        }
        let clusters: BTreeSet<Option<usize>> = gold_ids
            .iter()
            .map(|id| cluster_of.get(id.as_str()).copied())
            .collect();
        match Vec::from_iter(clusters).as_slice() {
            [Some(fold)] => {
                of.insert(query.qid.clone(), *fold);
            }
            [None, ..] => excluded.push((query.qid.clone(), "gold has an item in no cluster")),
            _ => excluded.push((query.qid.clone(), "gold spans several clusters")),
        }
    }
    excluded.sort();
    negatives.sort();
    shuffle(&mut negatives, seed);
    let count = seen_clusters.len();
    for (i, qid) in negatives.into_iter().enumerate() {
        if let Some(fold) = i.checked_rem(count) {
            of.insert(qid, fold);
        }
    }
    Folds {
        of,
        count,
        excluded,
    }
}

/// What the cross-validation needs, loaded once: the items that are not built-in, in the
/// order of the signals, the calibration queries and the hook's predictions for them.
pub struct CvData {
    pub items: Vec<Item>,
    pub queries: Vec<Query>,
    pub gold: Gold,
    pub folds: Folds,
    pub hook: Vec<Prediction>,
}

impl CvData {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let items = load_items(&data_dir.join("items.json"))?
            .into_iter()
            .filter(|item| !item.builtin)
            .collect();
        let queries = load_queries(&data_dir.join("calibration.v1.jsonl"))?;
        let gold = load_gold(&data_dir.join("gold.v1.json"))?;
        let folds = folds(
            &load_split(&data_dir.join("split.json"))?,
            &gold,
            &queries,
            SEED,
        );
        let hook = baseline::predict(data_dir, "calibration")?.hook;
        Ok(Self {
            items,
            queries,
            gold,
            folds,
            hook,
        })
    }
}

/// Out-of-fold results of one configuration, and the hook's on the same queries.
/// `threshold: None` means no threshold keeps false positives within `MAX_FP`: the
/// configuration is discarded, and the rest is measured at `STRICTEST`. `ece` is over every
/// predicted (query, item) pair, suggested or not.
#[derive(Debug, Clone)]
pub struct CvMetrics {
    pub threshold: Option<f64>,
    pub exact_all: f64,
    pub exact_pos: f64,
    pub fp: f64,
    pub ece: f64,
    pub hook_exact_pos: f64,
    pub hook_fp: f64,
}

/// Measures a head over `features` out of fold. `signals` are `variant`'s, indexed
/// `[query][item]` in the order of `ctx.queries` and `ctx.items`; queries without a fold are
/// not scored. With `drop_half`, each query is predicted on its gold and half of its other
/// items, with BM25 recomputed over them, at the threshold chosen on all of them.
pub fn evaluate_config(
    signals: &[Vec<ItemSignals>],
    variant: TextVariant,
    ctx: &CvData,
    features: &[Feature],
    drop_half: bool,
) -> Result<CvMetrics> {
    if signals.len() != ctx.queries.len() {
        bail!(
            "{} signal rows for {} queries",
            signals.len(),
            ctx.queries.len()
        );
    }
    let scored: Vec<Query> = ctx
        .queries
        .iter()
        .filter(|q| ctx.folds.of.contains_key(&q.qid))
        .cloned()
        .collect();
    let docs: Vec<String> = ctx
        .items
        .iter()
        .map(|item| variants::bm25_doc(variant, item))
        .collect();
    let all_items = out_of_fold(signals, &docs, ctx, features, false)?;
    // The threshold belongs to the configuration, so the drop-half check does not re-pick it.
    let threshold = pick_threshold(&ctx.gold, &scored, &all_items);
    let predicted = if drop_half {
        out_of_fold(signals, &docs, ctx, features, true)?
    } else {
        all_items
    };
    // With no unseen set, every positive is counted under `seen`.
    let no_unseen = BTreeSet::new();
    let head = report(
        &ctx.gold,
        &above(&predicted, threshold.unwrap_or(STRICTEST)),
        &scored,
        &no_unseen,
    );
    let hook = report(&ctx.gold, &ctx.hook, &scored, &no_unseen);
    let pairs: Vec<(f32, bool)> = predicted
        .iter()
        .flat_map(|pred| {
            let gold = gold_ids(&ctx.gold, &pred.qid);
            let ps = pred.scores.iter().flatten().copied();
            ps.zip(&pred.ids).map(move |(p, id)| (p, gold.contains(id)))
        })
        .collect();
    Ok(CvMetrics {
        threshold,
        exact_all: head.exact_all,
        exact_pos: head.seen.exact,
        fp: head.negatives.fp_rate,
        ece: ece(&pairs),
        hook_exact_pos: hook.seen.exact,
        hook_fp: hook.negatives.fp_rate,
    })
}

/// The `p` of every item of each scored query, in item order, from a head fitted on the
/// other folds. With `drop_half` the features are computed over the items the query keeps,
/// and BM25 over their `docs`.
fn out_of_fold(
    signals: &[Vec<ItemSignals>],
    docs: &[String],
    ctx: &CvData,
    features: &[Feature],
    drop_half: bool,
) -> Result<Vec<Prediction>> {
    struct Scored<'a> {
        index: usize,
        fold: usize,
        gold: &'a [String],
        /// Over every item: what the other folds are fitted on.
        rows: Vec<Vec<f64>>,
    }
    let scored: Vec<Scored> = ctx
        .queries
        .iter()
        .enumerate()
        .filter_map(|(index, q)| {
            Some(Scored {
                index,
                fold: *ctx.folds.of.get(&q.qid)?,
                gold: gold_ids(&ctx.gold, &q.qid),
                rows: feature_rows(&signals[index], features),
            })
        })
        .collect();

    let mut predictions = Vec::new();
    for fold in 0..ctx.folds.count {
        let samples: Vec<(Vec<f64>, bool)> = scored
            .iter()
            .filter(|q| q.fold != fold)
            .flat_map(|q| {
                q.rows
                    .iter()
                    .zip(&ctx.items)
                    .map(|(row, item)| (row.clone(), q.gold.contains(&item.id)))
            })
            .collect();
        let (weights, bias) = fit_logistic(&samples)?;
        let head = Head {
            features: features.to_vec(),
            weights,
            bias,
        };
        for q in scored.iter().filter(|q| q.fold == fold) {
            let query = &ctx.queries[q.index];
            let (kept, pool): (Vec<usize>, Vec<ItemSignals>) = if drop_half {
                let kept = half_kept(&query.qid, q.gold, &ctx.items);
                let pool = reduced_pool(&query.query, &signals[q.index], docs, &kept);
                (kept, pool)
            } else {
                ((0..ctx.items.len()).collect(), signals[q.index].clone())
            };
            predictions.push(Prediction {
                qid: query.qid.clone(),
                ids: kept.iter().map(|&k| ctx.items[k].id.clone()).collect(),
                scores: Some(head.scores(&pool)),
            });
        }
    }
    Ok(predictions)
}

fn gold_ids<'a>(gold: &'a Gold, qid: &str) -> &'a [String] {
    gold.get(qid)
        .and_then(|entry| entry.gold.as_deref())
        .unwrap_or_default()
}

/// The indices, in order, of the gold items and of half the others, picked by a seed
/// derived from `qid` so every configuration drops the same ones.
fn half_kept(qid: &str, gold: &[String], items: &[Item]) -> Vec<usize> {
    let (mut kept, mut others): (Vec<usize>, Vec<usize>) =
        (0..items.len()).partition(|&i| gold.contains(&items[i].id));
    let digest = Sha256::digest(qid.as_bytes());
    let qid_bits = u64::from_le_bytes(digest[..8].try_into().expect("8 bytes"));
    shuffle(&mut others, SEED ^ qid_bits);
    kept.extend(&others[..others.len() / 2]);
    kept.sort_unstable();
    kept
}

/// The signals of the `kept` items, with BM25 recomputed over their `docs` alone, as the
/// daemon would score them if only those items were visible.
fn reduced_pool(
    query: &str,
    signals: &[ItemSignals],
    docs: &[String],
    kept: &[usize],
) -> Vec<ItemSignals> {
    let kept_docs: Vec<&str> = kept.iter().map(|&k| docs[k].as_str()).collect();
    kept.iter()
        .zip(bm25_scores(query, &kept_docs))
        .map(|(&k, bm25)| ItemSignals {
            chunk_cos: signals[k].chunk_cos.clone(),
            bm25,
        })
        .collect()
}

/// The grid threshold with the best `exact_all` among those with false positives within
/// `MAX_FP`; the higher one on a tie. `oof` holds every scored item with its `p`.
pub fn pick_threshold(gold: &Gold, queries: &[Query], oof: &[Prediction]) -> Option<f64> {
    let mut best: Option<(f64, f64)> = None;
    for threshold in (1..20).map(|i| f64::from(i) / 20.0) {
        let r = report(gold, &above(oof, threshold), queries, &BTreeSet::new());
        if r.negatives.fp_rate > MAX_FP {
            continue;
        }
        if best.is_none_or(|(exact, _)| r.exact_all >= exact) {
            best = Some((r.exact_all, threshold));
        }
    }
    best.map(|(_, threshold)| threshold)
}

/// The items whose shown `p` reaches `threshold`, best first.
fn above(oof: &[Prediction], threshold: f64) -> Vec<Prediction> {
    oof.iter()
        .map(|pred| {
            let mut hits: Vec<(&String, f32)> = pred
                .ids
                .iter()
                .zip(pred.scores.iter().flatten().copied())
                .filter(|&(_, p)| shown_score(p) >= threshold)
                .collect();
            hits.sort_by(|x, y| y.1.total_cmp(&x.1));
            Prediction {
                qid: pred.qid.clone(),
                ids: hits.iter().map(|&(id, _)| id.clone()).collect(),
                scores: Some(hits.iter().map(|&(_, p)| p).collect()),
            }
        })
        .collect()
}

/// The chosen configuration, if any keeps false positives within `MAX_FP`, and one markdown
/// table row per measurement made to choose it.
#[derive(Debug)]
pub struct Selection {
    pub chosen: Option<Choice>,
    pub log: Vec<String>,
}

#[derive(Debug)]
pub struct Choice {
    pub variant: TextVariant,
    pub features: Vec<Feature>,
    pub metrics: CvMetrics,
}

/// The pre-registered choice. First the item text, with `[Cos]`: the simplest variant
/// within less than a point of the best wins (T0, then T1 or T3, then T2). Then forward
/// selection from `[Cos]`: each round adds the feature that raises `exact_all` most, if it
/// raises it by at least a point. A discarded configuration never wins; with no valid text
/// variant nothing is chosen.
pub fn select(
    mut eval: impl FnMut(TextVariant, &[Feature]) -> Result<CvMetrics>,
) -> Result<Selection> {
    let mut log = Vec::new();
    let mut measure = |variant: TextVariant, features: &[Feature]| -> Result<CvMetrics> {
        let metrics = eval(variant, features)?;
        log.push(row(variant, features, &metrics));
        Ok(metrics)
    };

    let mut by_variant = Vec::new();
    for variant in VARIANTS {
        by_variant.push((variant, measure(variant, &[Feature::Cos])?));
    }
    by_variant.retain(|(_, m)| m.threshold.is_some());
    let best = by_variant
        .iter()
        .map(|(_, m)| m.exact_all)
        .fold(f64::NEG_INFINITY, f64::max);
    let Some((variant, mut metrics)) = by_variant
        .into_iter()
        .filter(|(_, m)| !gains_a_point(best, m.exact_all))
        .min_by(|(v, m), (w, n)| {
            complexity(*v)
                .cmp(&complexity(*w))
                .then(n.exact_all.total_cmp(&m.exact_all))
        })
    else {
        return Ok(Selection { chosen: None, log });
    };

    let mut features = vec![Feature::Cos];
    let mut candidates = CANDIDATES.to_vec();
    loop {
        let mut round_best: Option<(usize, CvMetrics)> = None;
        for (i, &candidate) in candidates.iter().enumerate() {
            let trial = [features.as_slice(), &[candidate]].concat();
            let m = measure(variant, &trial)?;
            let better = round_best
                .as_ref()
                .is_none_or(|(_, b)| m.exact_all > b.exact_all);
            if m.threshold.is_some() && better {
                round_best = Some((i, m));
            }
        }
        match round_best {
            Some((i, m)) if gains_a_point(m.exact_all, metrics.exact_all) => {
                features.push(candidates.remove(i));
                metrics = m;
            }
            _ => break,
        }
    }
    Ok(Selection {
        chosen: Some(Choice {
            variant,
            features,
            metrics,
        }),
        log,
    })
}

/// Whether `new` beats `old` by at least `MIN_GAIN_POINTS`. The tolerance keeps a gain of
/// exactly one point from failing on rounding.
fn gains_a_point(new: f64, old: f64) -> bool {
    (new - old) * 100.0 >= MIN_GAIN_POINTS - 1e-9
}

/// T0 is what the daemon scores today; T2 changes the cache to several vectors per item.
fn complexity(variant: TextVariant) -> u8 {
    match variant {
        TextVariant::T0 => 0,
        TextVariant::T1 | TextVariant::T3 => 1,
        TextVariant::T2 => 2,
    }
}

const TABLE_HEADER: &str = "| Variant | Features | Threshold | Exact all | Exact pos | FP | ECE | Hook exact pos | Hook FP |\n\
                            |---|---|---|---|---|---|---|---|---|\n";

fn row(variant: TextVariant, features: &[Feature], m: &CvMetrics) -> String {
    let pct = |x: f64| format!("{:.1} %", x * 100.0);
    let threshold = m.threshold.map_or("none".to_owned(), |t| format!("{t:.2}"));
    format!(
        "| {variant:?} | {features:?} | {threshold} | {} | {} | {} | {:.3} | {} | {} |",
        pct(m.exact_all),
        pct(m.exact_pos),
        pct(m.fp),
        m.ece,
        pct(m.hook_exact_pos),
        pct(m.hook_fp),
    )
}

/// Runs the selection on `data_dir`'s calibration set with granite and returns the markdown
/// report of `report_selection`.
pub fn select_report(data_dir: &Path, granite: &Granite) -> Result<String> {
    let ctx = CvData::load(data_dir)?;
    // Each variant's signals are computed once and shared by all its configurations.
    let by_variant: Vec<(TextVariant, Vec<Vec<ItemSignals>>)> = VARIANTS
        .iter()
        .map(|&variant| {
            let signals = variants::signals(variant, &ctx.items, &ctx.queries, |q, t| {
                granite.chunk_similarities(q, t)
            })?;
            Ok((variant, signals))
        })
        .collect::<Result<_>>()?;
    let signals_of = |variant: TextVariant| {
        let found = by_variant.iter().find(|(v, _)| *v == variant);
        found
            .map(|(_, signals)| signals.as_slice())
            .expect("signals of every variant")
    };
    report_selection(&ctx, |variant, features, drop_half| {
        evaluate_config(signals_of(variant), variant, &ctx, features, drop_half)
    })
}

/// Runs `select` with `measure(variant, features, drop_half)` and returns the markdown report:
/// every measurement, then the choice, its drop-half check and the step C trigger. With no
/// valid configuration the measurements are still reported, and say why nothing was chosen.
pub fn report_selection(
    ctx: &CvData,
    mut measure: impl FnMut(TextVariant, &[Feature], bool) -> Result<CvMetrics>,
) -> Result<String> {
    let selection = select(|variant, features| measure(variant, features, false))?;
    let excluded: Vec<String> = ctx
        .folds
        .excluded
        .iter()
        .map(|(qid, reason)| format!("{qid} ({reason})"))
        .collect();
    let mut out = format!(
        "## System 1 cross-validation (calibration set, one cluster out)\n\n\
         {} folds, {} queries scored. Positives left out: {}.\n\n\
         {TABLE_HEADER}{}\n\n",
        ctx.folds.count,
        ctx.folds.of.len(),
        if excluded.is_empty() {
            "none".to_owned()
        } else {
            excluded.join(", ")
        },
        selection.log.join("\n"),
    );
    let Some(choice) = selection.chosen else {
        out.push_str(&format!(
            "## Chosen\n\nNo configuration keeps false positives within {MAX_FP}: nothing is \
             chosen, so there is no drop-half check and no step C trigger.\n"
        ));
        return Ok(out);
    };

    let dropped = measure(choice.variant, &choice.features, true)?;
    let chosen = &choice.metrics;
    let loss = (chosen.exact_all - dropped.exact_all) * 100.0;
    let gain = (chosen.exact_pos - chosen.hook_exact_pos) * 100.0;
    out.push_str(&format!(
        "## Chosen\n\n{TABLE_HEADER}{}\n\n\
         ## Half of the non-gold items dropped\n\n{TABLE_HEADER}{}\n\n\
         {loss:.1} points of exact all lost, full-pool ECE {:.3}: {} (at most \
         {DROP_HALF_MAX_LOSS_POINTS} points lost and full-pool ECE at most {MAX_ECE}). \
         The drop-half ECE ({:.3}) is informational only: keeping every gold item while \
         halving the rest raises the share of gold pairs, which inflates it.\n\n\
         ## Step C trigger\n\n\
         Exact on positives minus the hook's on the same queries: {gain:+.1} points. {}\n",
        row(choice.variant, &choice.features, chosen),
        row(choice.variant, &choice.features, &dropped),
        chosen.ece,
        if drop_half_passes(chosen, &dropped) {
            "passes"
        } else {
            "FAILS"
        },
        dropped.ece,
        if gain < STEP_C_GAIN_POINTS {
            format!("Under {STEP_C_GAIN_POINTS}: **step C needed**.")
        } else {
            format!("At least {STEP_C_GAIN_POINTS}: step C not needed.")
        },
    ));
    Ok(out)
}

/// Whether the chosen configuration survives half of the non-gold items going away: it loses
/// at most `DROP_HALF_MAX_LOSS_POINTS` of `exact_all` and its full-pool ECE is within
/// `MAX_ECE`. The drop-half ECE is left out on purpose: the drop oversamples gold pairs.
fn drop_half_passes(chosen: &CvMetrics, dropped: &CvMetrics) -> bool {
    let loss = (chosen.exact_all - dropped.exact_all) * 100.0;
    loss <= DROP_HALF_MAX_LOSS_POINTS && chosen.ece <= MAX_ECE
}

/// Fisher-Yates driven by splitmix64.
fn shuffle<T>(values: &mut [T], seed: u64) {
    let mut state = seed;
    for i in (1..values.len()).rev() {
        values.swap(i, (splitmix64(&mut state) % (i as u64 + 1)) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_half_keeps_the_gold_and_half_of_the_rest_the_same_way_each_time() {
        let items: Vec<Item> = (0..11)
            .map(|i| Item {
                id: format!("i{i}"),
                version: 1,
                kind: "skill".into(),
                builtin: false,
                description: String::new(),
                tags: Vec::new(),
                content: String::new(),
                content_sha256: String::new(),
            })
            .collect();
        let gold = ["i3".to_owned()];
        let kept = half_kept("q1", &gold, &items);
        assert!(kept.contains(&3), "{kept:?}");
        assert_eq!(kept.len(), 1 + 10 / 2, "{kept:?}");
        assert!(kept.is_sorted(), "{kept:?}");
        assert_eq!(kept, half_kept("q1", &gold, &items));
    }

    fn measured(exact_all: f64, ece: f64) -> CvMetrics {
        CvMetrics {
            threshold: Some(0.7),
            exact_all,
            exact_pos: 0.0,
            fp: 0.0,
            ece,
            hook_exact_pos: 0.0,
            hook_fp: 0.0,
        }
    }

    #[test]
    fn the_drop_half_check_reads_the_loss_and_the_full_pool_ece() {
        // A large drop-half ECE alone does not fail it: gold oversampling inflates it.
        assert!(drop_half_passes(
            &measured(0.60, 0.05),
            &measured(0.58, 0.40)
        ));
        assert!(!drop_half_passes(
            &measured(0.60, 0.05),
            &measured(0.56, 0.05)
        ));
        assert!(!drop_half_passes(
            &measured(0.60, 0.15),
            &measured(0.60, 0.05)
        ));
    }

    #[test]
    fn a_reduced_pool_gets_bm25_over_its_own_documents() {
        let docs: Vec<String> = ["tokio runtime", "tokio serde", "tokio clap", "json"]
            .map(String::from)
            .to_vec();
        let signals: Vec<ItemSignals> = (0..4)
            .map(|i| ItemSignals {
                chunk_cos: vec![i as f32],
                bm25: -1.0,
            })
            .collect();
        let reduced = reduced_pool("tokio", &signals, &docs, &[0, 3]);
        let full = bm25_scores(
            "tokio",
            &["tokio runtime", "tokio serde", "tokio clap", "json"],
        );
        let expected = bm25_scores("tokio", &["tokio runtime", "json"]);
        assert_eq!(reduced.len(), 2);
        assert_eq!(
            (reduced[0].bm25, reduced[1].bm25),
            (expected[0], expected[1])
        );
        // "tokio" is rarer in the reduced pool, so its IDF, and the score, rise.
        assert!(reduced[0].bm25 > full[0], "{reduced:?} vs {full:?}");
        assert_eq!(reduced[1].chunk_cos, [3.0]);
    }
}
