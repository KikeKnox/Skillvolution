//! Fits the System 1 calibration and scores System 1 against the gold sets, in process:
//! no daemon, only the items of `items.json` that are not built-in agents.

use crate::{
    baseline::{self, Predictions},
    cv::CvData,
    data::{Gold, Query, load_gold, load_queries, load_unseen},
    items::{Item, export_json, load_items},
    metrics::{Prediction, exact_vector, paired_bootstrap, report},
    variants::{self, TextVariant},
};
use anyhow::{Context, Result, bail};
use skillvolution::vault::Vault;
use skillvolution_system1::{
    calibration::{self, BM25_NOT_SENT, Calibration},
    daemon::{ItemScorer, Outcome},
    engine::ModelScorer,
    features::{Feature, Head, ItemSignals, feature_rows},
    fetch::MODEL,
    model::{Scorer, gte_reranker::GteReranker},
    protocol::{ItemRef, Kind, THRESHOLD, shown_score},
};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
    sync::Mutex,
    thread::sleep,
    time::Duration,
};
use tempfile::TempDir;

/// Configuration B reranks this many of the best embedding matches.
const RERANK_TOP: usize = 15;
/// The stage 2 bar: points of exact-set accuracy on unseen items over the best baseline.
const REQUIRED_GAIN_POINTS: f64 = 5.0;

/// Ridge penalty on the weights and the bias: it keeps the fit finite when the classes separate.
const L2: f64 = 1e-3;
const MAX_ITERATIONS: usize = 100;
const STEP_TOLERANCE: f64 = 1e-9;

/// A raw score per item for a query: a cosine similarity, or a reranker logit.
pub trait Similarity {
    /// One score per text, in order. `f32::NEG_INFINITY` means "never suggested".
    fn similarities(&self, query: &str, texts: &[String]) -> Result<Vec<f32>>;

    /// The probability `head` gives each of `items` for `query`, in order: the item's single
    /// text scored by `similarities`. Configuration A overrides it with the production scorer.
    fn probabilities(&self, query: &str, items: &[Item], head: &Head) -> Result<Vec<f32>> {
        if head.features != [Feature::Cos] {
            bail!(
                "a raw similarity only supports a cos-only head, not {:?}",
                head.features
            );
        }
        let texts: Vec<String> = items
            .iter()
            .flat_map(|item| variants::texts(TextVariant::T0, item))
            .collect();
        let scores = self.similarities(query, &texts)?;
        Ok(scores.iter().map(|&x| head.p(&[f64::from(x)])).collect())
    }
}

/// Configuration A: granite embeddings, as the daemon scores them.
pub struct Granite {
    scorer: ModelScorer,
    /// The vector of each text embedded so far, by text, in memory only.
    vectors: Mutex<HashMap<String, Vec<f32>>>,
    /// The temporary vault `probabilities` scores from: made on its first call, deleted
    /// with `self`.
    vault: Mutex<Option<TempDir>>,
}

impl Granite {
    /// Loads the model from `model_dir`, which must pass the pin's verification.
    pub fn load(model_dir: &Path) -> Result<Self> {
        let scorer = ModelScorer::start(&MODEL, model_dir.to_path_buf())?;
        for _ in 0..600 {
            if scorer.ready() {
                return Ok(Self {
                    scorer,
                    vectors: Mutex::default(),
                    vault: Mutex::default(),
                });
            }
            sleep(Duration::from_millis(100));
        }
        bail!(
            "the System 1 model did not load from {}",
            model_dir.display()
        )
    }

    /// The cosine of each chunk of `query` against each text, in order.
    pub fn chunk_similarities(&self, query: &str, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let vectors = self.with_vectors(texts)?;
        let scores = self.scorer.chunk_scores(query, &vectors)?;
        Ok(scores.into_iter().map(|(_, chunks)| chunks).collect())
    }

    /// Each text as `("", vector of the text)`, embedding the texts not seen yet.
    fn with_vectors(&self, texts: &[String]) -> Result<Vec<(String, Vec<f32>)>> {
        let mut known = self.vectors.lock().unwrap();
        let missing: Vec<&str> = texts
            .iter()
            .map(String::as_str)
            .filter(|text| !known.contains_key(*text))
            .collect();
        let vectors = self.scorer.embed(&missing)?;
        for (text, vector) in missing.iter().zip(vectors) {
            known.entry((*text).to_owned()).or_insert(vector);
        }
        Ok(texts
            .iter()
            .map(|text| (String::new(), known[text].clone()))
            .collect())
    }

    /// A temporary vault with `items` at their versions, every vector written by the
    /// daemon's backfill.
    fn filled_vault(&self, items: &[Item]) -> Result<TempDir> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(VAULT_FILE);
        Vault::open(&path)?.import_json(&export_json(items))?;
        self.scorer.backfill(&path)?;
        Ok(dir)
    }
}

/// The file name of the temporary vault inside its directory.
const VAULT_FILE: &str = "vault.db";

impl Similarity for Granite {
    fn similarities(&self, query: &str, texts: &[String]) -> Result<Vec<f32>> {
        let vectors = self.with_vectors(texts)?;
        let scores = self.scorer.raw_scores(query, &vectors)?;
        Ok(scores.into_iter().map(|(_, score)| score).collect())
    }

    /// Scores as the daemon does: `ModelScorer::score` reads the vectors of `items` from a
    /// vault, with the calibration it ships with, so `head` is not used. The vault is filled
    /// from the `items` of the first call; every later call must score the same items.
    fn probabilities(&self, query: &str, items: &[Item], _head: &Head) -> Result<Vec<f32>> {
        let mut vault = self.vault.lock().unwrap();
        if vault.is_none() {
            *vault = Some(self.filled_vault(items)?);
        }
        let path = vault
            .as_ref()
            .expect("filled above")
            .path()
            .join(VAULT_FILE);
        let refs: Vec<ItemRef> = items
            .iter()
            .map(|item| ItemRef {
                id: item.id.clone(),
                version: item.version,
            })
            .collect();
        match self.scorer.score(query, &path, &refs, Kind::Skill)? {
            Outcome::Scores(scores) => Ok(scores.into_iter().map(|(_, p)| p).collect()),
            Outcome::NotReady => bail!("an item has no vector in the evaluation vault"),
        }
    }
}

/// Reference configuration B: the gte reranker over the `RERANK_TOP` best granite matches.
/// It is not pinned or verified like the daemon's model: it only feeds the report.
pub struct GraniteGte {
    granite: Granite,
    reranker: GteReranker,
}

impl GraniteGte {
    pub fn load(model_dir: &Path, reranker_dir: &Path) -> Result<Self> {
        Ok(Self {
            granite: Granite::load(model_dir)?,
            reranker: GteReranker::load(reranker_dir)?,
        })
    }
}

impl Similarity for GraniteGte {
    fn similarities(&self, query: &str, texts: &[String]) -> Result<Vec<f32>> {
        let cosines = self.granite.similarities(query, texts)?;
        let mut best: Vec<usize> = (0..texts.len()).collect();
        best.sort_by(|&x, &y| cosines[y].total_cmp(&cosines[x]));
        best.truncate(RERANK_TOP);
        let docs: Vec<&str> = best.iter().map(|&i| texts[i].as_str()).collect();
        let logits = self.reranker.score(query, &docs)?;
        let mut scores = vec![f32::NEG_INFINITY; texts.len()];
        for (&index, logit) in best.iter().zip(logits) {
            scores[index] = logit;
        }
        Ok(scores)
    }
}

/// Fits the heads on the non-disputed queries of `data_dir`'s calibration set, over the
/// texts of `variant`: the skills head over `features`, the agents head over `[Cos]`.
/// `chunk_similarities` gives the cosine of each query chunk for each text, as for
/// `variants::signals`. Queries whose gold has an unseen item are left out, as in the
/// cross-validation; their number comes back with the calibration. `bm25_rel` is refused:
/// the daemon is never sent BM25, so the served head could not use it.
pub fn fit(
    data_dir: &Path,
    variant: TextVariant,
    features: &[Feature],
    chunk_similarities: impl Fn(&str, &[String]) -> Result<Vec<Vec<f32>>>,
) -> Result<(Calibration, usize)> {
    if features.contains(&Feature::Bm25Rel) {
        bail!("--features bm25_rel: {BM25_NOT_SENT}");
    }
    let ctx = CvData::load(data_dir)?;
    let unseen = load_unseen(&data_dir.join("split.json"))?;
    let signals = variants::signals(variant, &ctx.items, &ctx.queries, chunk_similarities)?;
    let mut skipped = 0;
    let mut pools: Vec<(&[String], &[ItemSignals])> = Vec::new();
    for (query, pool) in ctx.queries.iter().zip(&signals) {
        let Some(gold) = ctx.gold.get(&query.qid).and_then(|e| e.gold.as_deref()) else {
            continue;
        };
        if gold.iter().any(|id| unseen.contains(id)) {
            skipped += 1;
            continue;
        }
        pools.push((gold, pool.as_slice()));
    }
    Ok((fit_calibration(&ctx.items, &pools, features)?, skipped))
}

/// The calibration fitted on `pools`: for each query, its gold ids and the signals of every
/// item, in the order of `items`.
pub fn fit_calibration(
    items: &[Item],
    pools: &[(&[String], &[ItemSignals])],
    skill_features: &[Feature],
) -> Result<Calibration> {
    Ok(Calibration {
        version: calibration::VERSION,
        fitted: true,
        skills: fit_head(items, pools, skill_features)?,
        agents: fit_head(items, pools, &[Feature::Cos])?,
    })
}

fn fit_head(
    items: &[Item],
    pools: &[(&[String], &[ItemSignals])],
    features: &[Feature],
) -> Result<Head> {
    if features.is_empty() {
        bail!("a head needs at least one feature");
    }
    let mut samples = Vec::new();
    for (gold, signals) in pools {
        let rows = feature_rows(signals, features);
        samples.extend(
            rows.into_iter()
                .zip(items)
                .map(|(row, item)| (row, gold.contains(&item.id))),
        );
    }
    let (weights, bias) = fit_logistic(&samples)?;
    Ok(Head {
        features: features.to_vec(),
        weights,
        bias,
    })
}

/// Fits `p = sigmoid(a·x + b)` on the raw scores of `sim` (config B's reranker logits, which
/// the cosine pipeline of `fit` cannot give), on the non-disputed calibration queries.
pub fn fit_similarity(data_dir: &Path, sim: &dyn Similarity) -> Result<Calibration> {
    let data = Data::load(data_dir)?;
    let queries = load_queries(&data_dir.join("calibration.v1.jsonl"))?;
    let raw = data.raw_scores(sim, &queries)?;
    let mut samples = Vec::new();
    for (query, scores) in queries.iter().zip(&raw) {
        let Some(gold_ids) = data.gold.get(&query.qid).and_then(|e| e.gold.as_ref()) else {
            continue;
        };
        let pairs = data.items.iter().zip(scores).filter(|(_, x)| x.is_finite());
        samples.extend(pairs.map(|(item, &x)| (vec![f64::from(x)], gold_ids.contains(&item.id))));
    }
    let (weights, bias) = fit_logistic(&samples)?;
    let head = Head {
        features: vec![Feature::Cos],
        weights,
        bias,
    };
    Ok(Calibration {
        version: calibration::VERSION,
        fitted: true,
        skills: head.clone(),
        agents: head,
    })
}

/// Writes the fitted parameters where `Calibration::embedded` reads them.
pub fn write_calibration(path: &Path, calibration: &Calibration) -> Result<()> {
    let json = serde_json::to_string(calibration)?;
    fs::write(path, format!("{json}\n")).with_context(|| format!("write {}", path.display()))
}

/// Logistic regression of the labels on the features by Newton's method with step
/// halving. Returns the weights, one per feature, and the bias. The ridge penalty `L2` keeps
/// them finite on separable data; `MAX_ITERATIONS` bounds the rest.
pub fn fit_logistic(samples: &[(Vec<f64>, bool)]) -> Result<(Vec<f64>, f64)> {
    let Some((first, _)) = samples.first() else {
        bail!("no (query, item) pairs to fit the calibration on");
    };
    let n = first.len();
    if samples.iter().any(|(x, _)| x.len() != n) {
        bail!("every sample needs the same {n} features");
    }
    if samples
        .iter()
        .any(|(x, _)| x.iter().any(|v| !v.is_finite()))
    {
        bail!("a feature value is not finite (NaN or infinite)");
    }
    // The bias is the weight of a constant last feature.
    let rows: Vec<(Vec<f64>, f64)> = samples
        .iter()
        .map(|(x, label)| (x.iter().copied().chain([1.0]).collect(), f64::from(*label)))
        .collect();
    let mut theta = vec![0.0; n + 1];
    let mut loss = penalized_loss(&rows, &theta);
    for _ in 0..MAX_ITERATIONS {
        let mut grad: Vec<f64> = theta.iter().map(|t| L2 * t).collect();
        let mut hessian = vec![vec![0.0; n + 1]; n + 1];
        for (j, row) in hessian.iter_mut().enumerate() {
            row[j] = L2;
        }
        for (x, label) in &rows {
            let p = sigmoid(dot(&theta, x));
            let (residual, weight) = (p - label, p * (1.0 - p));
            for j in 0..=n {
                grad[j] += residual * x[j];
                for k in 0..=n {
                    hessian[j][k] += weight * x[j] * x[k];
                }
            }
        }
        let delta = solve(hessian, grad);
        let stepped = |step: f64| -> Vec<f64> {
            theta
                .iter()
                .zip(&delta)
                .map(|(t, d)| t - step * d)
                .collect()
        };
        let mut step = 1.0;
        let mut next = penalized_loss(&rows, &stepped(step));
        while next > loss && step > STEP_TOLERANCE {
            step /= 2.0;
            next = penalized_loss(&rows, &stepped(step));
        }
        if next > loss {
            break;
        }
        theta = stepped(step);
        loss = next;
        if delta.iter().all(|d| (step * d).abs() < STEP_TOLERANCE) {
            break;
        }
    }
    let bias = theta.pop().expect("theta holds the bias");
    Ok((theta, bias))
}

fn penalized_loss(rows: &[(Vec<f64>, f64)], theta: &[f64]) -> f64 {
    let nll: f64 = rows
        .iter()
        .map(|(x, label)| {
            let z = dot(theta, x);
            z.max(0.0) + (-z.abs()).exp().ln_1p() - label * z
        })
        .sum();
    nll + L2 / 2.0 * dot(theta, theta)
}

/// Solves `a · x = b` by Gaussian elimination. The ridge term makes the Hessian positive
/// definite, so no pivot is zero and none needs swapping.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for col in 0..n {
        let pivot = a[col].clone();
        for row in col + 1..n {
            let factor = a[row][col] / pivot[col];
            for (x, p) in a[row][col..].iter_mut().zip(&pivot[col..]) {
                *x -= factor * p;
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let rest: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - rest) / a[row][row];
    }
    x
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn sigmoid(z: f64) -> f64 {
    1.0 / (1.0 + (-z).exp())
}

/// Scores `set` (`test` or `calibration`) with `calibration` and returns a markdown report
/// that includes the comparison with the best lexical baseline and the stage 2 verdict.
pub fn evaluate(
    data_dir: &Path,
    set: &str,
    sim: &dyn Similarity,
    calibration: &Calibration,
) -> Result<String> {
    let data = Data::load(data_dir)?;
    let unseen = load_unseen(&data_dir.join("split.json"))?;
    let queries = load_queries(&data_dir.join(format!("{set}.v1.jsonl")))?;
    let probabilities = data.probabilities(sim, &queries, &calibration.skills)?;
    let preds = data.suggestions(&queries, &probabilities, THRESHOLD);
    let system = report(&data.gold, &preds, &queries, &unseen);

    let lexical = baseline::predict(data_dir, set)?;
    let Predictions { cutoff, hook, bm25 } = lexical;
    let hook_report = report(&data.gold, &hook, &queries, &unseen);
    let bm25_report = report(&data.gold, &bm25, &queries, &unseen);
    let (name, best_preds, best) = if bm25_report.unseen.exact > hook_report.unseen.exact {
        ("BM25", bm25, bm25_report)
    } else {
        ("hook gate", hook, hook_report)
    };

    let unseen_of = |p: &[Prediction]| unseen_positives(&data.gold, p, &unseen);
    let gain = paired_bootstrap(
        &exact_vector(&data.gold, &unseen_of(&preds)),
        &exact_vector(&data.gold, &unseen_of(&best_preds)),
    );
    let gain_points = (system.unseen.exact - best.unseen.exact) * 100.0;
    let significant = gain.low > 0.0;
    let fp_ok = system.negatives.fp_rate <= best.negatives.fp_rate
        && system.negatives.fp_rate_es <= best.negatives.fp_rate_es;
    let verdict = |ok: bool| if ok { "met" } else { "NOT met" };

    Ok(format!(
        "## System 1 ({set}, {}, threshold {THRESHOLD:.3})\n\n{}\n\
         ## Best lexical baseline: {name} (BM25 cutoff {cutoff:.3})\n\n{}\n\
         ## Stage 2 criteria\n\n\
         - Unseen exact set, System 1 minus {name}: {gain_points:+.1} points; paired 95 % interval {:+.1} to {:+.1}. \
         Needs at least +{REQUIRED_GAIN_POINTS:.0} with the interval above 0: {}.\n\
         - False positives on negatives (all {:.1} %, es {:.1} %) at most the baseline's (all {:.1} %, es {:.1} %): {}.\n",
        describe(&calibration.skills),
        system.to_markdown(),
        best.to_markdown(),
        gain.low * 100.0,
        gain.high * 100.0,
        verdict(gain_points >= REQUIRED_GAIN_POINTS && significant),
        system.negatives.fp_rate * 100.0,
        system.negatives.fp_rate_es * 100.0,
        best.negatives.fp_rate * 100.0,
        best.negatives.fp_rate_es * 100.0,
        verdict(fp_ok),
    ))
}

/// A head as the reports print it: each feature with its weight, then the bias.
pub fn describe(head: &Head) -> String {
    let terms: Vec<String> = head
        .features
        .iter()
        .zip(&head.weights)
        .map(|(feature, weight)| format!("{feature:?} {weight:.3}"))
        .collect();
    format!("{}, bias {:.3}", terms.join(", "), head.bias)
}

/// What `set` would give at each of `thresholds` instead of `THRESHOLD`: report-only, to
/// show what the threshold trades. Scores the set once.
pub fn sweep(
    data_dir: &Path,
    set: &str,
    sim: &dyn Similarity,
    calibration: &Calibration,
    thresholds: &[f64],
) -> Result<String> {
    let data = Data::load(data_dir)?;
    let unseen = load_unseen(&data_dir.join("split.json"))?;
    let queries = load_queries(&data_dir.join(format!("{set}.v1.jsonl")))?;
    let probabilities = data.probabilities(sim, &queries, &calibration.skills)?;
    let mut out = format!(
        "## Threshold sweep ({set})\n\n\
         | Threshold | Exact seen | Exact unseen | Recall@3 seen | Recall@3 unseen | FP | FP es | Exact all |\n\
         |---|---|---|---|---|---|---|---|\n"
    );
    for &threshold in thresholds {
        let preds = data.suggestions(&queries, &probabilities, threshold);
        let r = report(&data.gold, &preds, &queries, &unseen);
        out.push_str(&format!(
            "| {threshold:.3} | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {:.1} % |\n",
            r.seen.exact * 100.0,
            r.unseen.exact * 100.0,
            r.seen.recall * 100.0,
            r.unseen.recall * 100.0,
            r.negatives.fp_rate * 100.0,
            r.negatives.fp_rate_es * 100.0,
            r.exact_all * 100.0,
        ));
    }
    Ok(out)
}

/// The items to score, with the gold, loaded from `data_dir`.
struct Data {
    items: Vec<Item>,
    gold: Gold,
}

impl Data {
    fn load(data_dir: &Path) -> Result<Self> {
        let items: Vec<Item> = load_items(&data_dir.join("items.json"))?
            .into_iter()
            .filter(|item| !item.builtin)
            .collect();
        let gold = load_gold(&data_dir.join("gold.v1.json"))?;
        Ok(Self { items, gold })
    }

    /// The raw score of every item for each query, in the order of `queries` and `items`: what
    /// config B's fit needs, since its logits have no production scorer.
    fn raw_scores(&self, sim: &dyn Similarity, queries: &[Query]) -> Result<Vec<Vec<f32>>> {
        let texts: Vec<String> = self
            .items
            .iter()
            .flat_map(|item| variants::texts(TextVariant::T0, item))
            .collect();
        queries
            .iter()
            .map(|q| sim.similarities(&q.query, &texts))
            .collect()
    }

    /// The probability of every item for each query, in the order of `queries` and `items`.
    fn probabilities(
        &self,
        sim: &dyn Similarity,
        queries: &[Query],
        head: &Head,
    ) -> Result<Vec<Vec<f32>>> {
        queries
            .iter()
            .map(|q| sim.probabilities(&q.query, &self.items, head))
            .collect()
    }

    /// The items at or above the threshold for each query, best first, with their `p`.
    fn suggestions(
        &self,
        queries: &[Query],
        probabilities: &[Vec<f32>],
        threshold: f64,
    ) -> Vec<Prediction> {
        queries
            .iter()
            .zip(probabilities)
            .map(|(query, scores)| {
                let mut hits: Vec<(&str, f32)> = self
                    .items
                    .iter()
                    .zip(scores)
                    .map(|(item, &p)| (item.id.as_str(), p))
                    .filter(|&(_, p)| shown_score(p) >= threshold)
                    .collect();
                hits.sort_by(|x, y| y.1.total_cmp(&x.1));
                Prediction {
                    qid: query.qid.clone(),
                    ids: hits.iter().map(|(id, _)| (*id).to_owned()).collect(),
                    scores: Some(hits.iter().map(|&(_, p)| p).collect()),
                }
            })
            .collect()
    }
}

/// The predictions of the positive queries that have an unseen item in their gold.
fn unseen_positives(
    gold: &Gold,
    preds: &[Prediction],
    unseen: &BTreeSet<String>,
) -> Vec<Prediction> {
    preds
        .iter()
        .filter(|p| {
            let ids = gold.get(&p.qid).and_then(|e| e.gold.as_ref());
            ids.is_some_and(|ids| ids.iter().any(|id| unseen.contains(id)))
        })
        .cloned()
        .collect()
}
