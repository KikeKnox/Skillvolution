//! Whether System 1's vectors find the skill a candidate lesson repeats: `duplicates.v1.jsonl`
//! holds rewrites of the snapshot's skills, and each must score its origin above a threshold.

use crate::items::{Item, load_items};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use skillvolution_system1::{
    engine::{ModelScorer, mean_of_slots},
    protocol::item_texts,
};
use std::{collections::BTreeSet, fmt::Write, fs, path::Path};

/// The share of the origins the threshold must keep on the half that chooses it. Above the
/// bar, so that the other half has room to fall.
const CALIBRATION_RECALL: f64 = 0.98;
/// The bar on the half that checks it, overall and in each language.
const REQUIRED_RECALL: f64 = 0.95;

/// One line of `duplicates.v1.jsonl`.
#[derive(Deserialize)]
struct Rewrites {
    origin: String,
    change: String,
    en: Lesson,
    es: Lesson,
}

#[derive(Deserialize)]
struct Lesson {
    description: String,
    tags: Vec<String>,
    content: String,
}

#[derive(Deserialize)]
struct Clusters {
    clusters: Vec<Vec<String>>,
}

/// How the cosines of a candidate's two texts (description with tags, body) and an item's two
/// make one similarity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// The best of the four.
    AnyPair,
    /// The best of description-description and body-body.
    SameSlot,
    /// The mean of description-description and body-body.
    Mean,
    Description,
    Body,
}

pub const SCHEMES: [Scheme; 5] = [
    Scheme::AnyPair,
    Scheme::SameSlot,
    Scheme::Mean,
    Scheme::Description,
    Scheme::Body,
];

impl Scheme {
    /// `cos[a][b]`: the candidate's text `a` against the item's text `b`.
    fn similarity(self, cos: [[f32; 2]; 2]) -> f32 {
        let (description, body) = (cos[0][0], cos[1][1]);
        match self {
            Scheme::AnyPair => description.max(body).max(cos[0][1]).max(cos[1][0]),
            Scheme::SameSlot => description.max(body),
            Scheme::Mean => mean_of_slots(description, body),
            Scheme::Description => description,
            Scheme::Body => body,
        }
    }
}

/// A candidate against every item of the snapshot.
struct Case {
    origin: usize,
    change: String,
    lang: &'static str,
    /// Per item, in snapshot order.
    cos: Vec<[[f32; 2]; 2]>,
}

/// What one threshold does to a set of candidates.
struct Measure {
    total: usize,
    found: usize,
    /// Items other than the origin above the threshold, per candidate, sorted.
    others: Vec<usize>,
}

impl Measure {
    fn recall(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        self.found as f64 / self.total as f64
    }

    fn mean_others(&self) -> f64 {
        if self.others.is_empty() {
            return 0.0;
        }
        self.others.iter().sum::<usize>() as f64 / self.others.len() as f64
    }
}

/// The highest of `origin_scores` that keeps at least `recall` of them; `None` without scores.
pub fn threshold_for(origin_scores: &[f32], recall: f64) -> Option<f32> {
    let mut sorted = origin_scores.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    // The product of a decimal recall can land a hair above the integer it means.
    let keep = (sorted.len() as f64 * recall - 1e-9).ceil() as usize;
    sorted.get(keep.clamp(1, sorted.len().max(1)) - 1).copied()
}

/// Whole clusters, largest first, each into the smaller half: the first half chooses the
/// threshold, the second checks it.
pub fn halves(mut clusters: Vec<Vec<String>>) -> [BTreeSet<String>; 2] {
    clusters.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    let mut halves = [BTreeSet::new(), BTreeSet::new()];
    for cluster in clusters {
        let smaller = usize::from(halves[1].len() < halves[0].len());
        halves[smaller].extend(cluster);
    }
    halves
}

fn measure<'a>(cases: impl Iterator<Item = &'a Case>, scheme: Scheme, threshold: f32) -> Measure {
    let mut result = Measure {
        total: 0,
        found: 0,
        others: Vec::new(),
    };
    for case in cases {
        let above = |at: usize| scheme.similarity(case.cos[at]) >= threshold;
        result.total += 1;
        result.found += usize::from(above(case.origin));
        let others = (0..case.cos.len()).filter(|&at| at != case.origin && above(at));
        result.others.push(others.count());
    }
    result.others.sort_unstable();
    result
}

/// How many of `cases` rank their origin strictly first; a tie is not first.
fn first(cases: &[&Case], scheme: Scheme) -> usize {
    let is_first = |case: &&&Case| {
        let score = |at: usize| scheme.similarity(case.cos[at]);
        (0..case.cos.len()).all(|at| at == case.origin || score(at) < score(case.origin))
    };
    cases.iter().filter(is_first).count()
}

/// The report over `data_dir`'s snapshot, split and rewrites, embedding with `scorer`.
pub fn run(data_dir: &Path, scorer: &ModelScorer) -> Result<String> {
    let items: Vec<Item> = load_items(&data_dir.join("items.json"))?
        .into_iter()
        .filter(|item| item.kind == "skill")
        .collect();
    let split: Clusters = serde_json::from_str(&read(&data_dir.join("split.json"))?)?;
    let [calibration_ids, check_ids] = halves(split.clusters);
    let cases = cases(data_dir, &items, scorer)?;
    let of = |half: &BTreeSet<String>| -> Vec<&Case> {
        cases
            .iter()
            .filter(|case| half.contains(&items[case.origin].id))
            .collect()
    };
    let (calibration, check) = (of(&calibration_ids), of(&check_ids));
    ensure!(
        !calibration.is_empty() && !check.is_empty(),
        "a half has no candidates"
    );
    let unplaced: BTreeSet<&str> = cases
        .iter()
        .map(|case| items[case.origin].id.as_str())
        .filter(|id| !calibration_ids.contains(*id) && !check_ids.contains(*id))
        .collect();

    let mut out = format!(
        "# Duplicate search\n\n{} skills; {} candidates choose the threshold, {} check it\n\n\
         | scheme | origin first | threshold | calibration recall | others (mean) | check recall | en | es | others (mean / median / max) |\n\
         |---|---|---|---|---|---|---|---|---|\n",
        items.len(),
        calibration.len(),
        check.len()
    );
    let mut best: Option<(f64, Scheme, f32)> = None;
    for scheme in SCHEMES {
        let scores: Vec<f32> = calibration
            .iter()
            .map(|case| scheme.similarity(case.cos[case.origin]))
            .collect();
        let threshold =
            threshold_for(&scores, CALIBRATION_RECALL).context("no calibration candidates")?;
        let chosen_on = measure(calibration.iter().copied(), scheme, threshold);
        let all = measure(check.iter().copied(), scheme, threshold);
        let in_lang = |lang: &str| {
            measure(
                check.iter().copied().filter(|case| case.lang == lang),
                scheme,
                threshold,
            )
        };
        let (en, es) = (in_lang("en"), in_lang("es"));
        writeln!(
            out,
            "| {scheme:?} | {}/{} | {threshold:.3} | {:.1} % | {:.2} | {}/{} ({:.1} %) | {}/{} | {}/{} | {:.2} / {} / {} |",
            first(&check, scheme),
            check.len(),
            chosen_on.recall() * 100.0,
            chosen_on.mean_others(),
            all.found,
            all.total,
            all.recall() * 100.0,
            en.found,
            en.total,
            es.found,
            es.total,
            all.mean_others(),
            all.others[all.others.len() / 2],
            all.others.last().copied().unwrap_or_default(),
        )?;
        if best.is_none_or(|(others, ..)| chosen_on.mean_others() < others) {
            best = Some((chosen_on.mean_others(), scheme, threshold));
        }
    }

    let (_, scheme, threshold) = best.context("no scheme")?;
    let passes = ["en", "es"].iter().all(|&lang| {
        let in_lang = check.iter().copied().filter(|case| case.lang == lang);
        measure(in_lang, scheme, threshold).recall() >= REQUIRED_RECALL
    });
    writeln!(
        out,
        "\nChosen on calibration (fewest others): {scheme:?} at {threshold:.3}. Recall bar of {:.0} % in both languages: {}.\n\n## Origins missed on the check half",
        REQUIRED_RECALL * 100.0,
        if passes { "met" } else { "NOT met" },
    )?;
    for case in &check {
        let score = scheme.similarity(case.cos[case.origin]);
        if score < threshold {
            writeln!(
                out,
                "- {} ({}, {}): {score:.3}",
                items[case.origin].id, case.lang, case.change
            )?;
        }
    }
    if !unplaced.is_empty() {
        writeln!(
            out,
            "\n## Not measured: origin in neither half\n\n{}",
            unplaced.into_iter().collect::<Vec<_>>().join(", ")
        )?;
    }
    writeln!(out, "\n## Strongest other items on the check half")?;
    let mut others: Vec<(f32, &Case, usize)> = check
        .iter()
        .flat_map(|case| {
            (0..items.len())
                .filter(|&at| at != case.origin)
                .map(move |at| (scheme.similarity(case.cos[at]), *case, at))
        })
        .collect();
    others.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (score, case, at) in others.iter().take(25) {
        writeln!(
            out,
            "- {score:.3} {} ({}) ~ {}",
            items[case.origin].id, case.lang, items[*at].id
        )?;
    }
    Ok(out)
}

/// The rows of `duplicates.v1.jsonl`; a line that does not parse (a half-written last one)
/// is an error naming it.
fn rewrites(path: &Path) -> Result<Vec<Rewrites>> {
    let mut rows = Vec::new();
    for (at, line) in read(path)?.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row = serde_json::from_str(line)
            .with_context(|| format!("{} line {} does not parse", path.display(), at + 1))?;
        rows.push(row);
    }
    Ok(rows)
}

/// Embeds every item and candidate in one pass and scores each candidate against every item.
fn cases(data_dir: &Path, items: &[Item], scorer: &ModelScorer) -> Result<Vec<Case>> {
    let rows = rewrites(&data_dir.join("duplicates.v1.jsonl"))?;
    let mut texts: Vec<[String; 2]> = items
        .iter()
        .map(|item| texts(&item.description, &item.tags, &item.content))
        .collect();
    for row in &rows {
        for lesson in [&row.en, &row.es] {
            texts.push(texts_of(lesson));
        }
    }
    let flat: Vec<&str> = texts.iter().flatten().map(String::as_str).collect();
    let vectors = scorer.embed(&flat)?;
    ensure!(
        vectors.len() == flat.len() && vectors.iter().flatten().all(|x| x.is_finite()),
        "the model returned missing or non-finite vectors"
    );
    let pair = |at: usize| [&vectors[2 * at], &vectors[2 * at + 1]];

    let mut cases = Vec::new();
    for (n, row) in rows.iter().enumerate() {
        let origin = items
            .iter()
            .position(|item| item.id == row.origin)
            .with_context(|| format!("{} is not in the snapshot", row.origin))?;
        for (k, lang) in ["en", "es"].into_iter().enumerate() {
            let candidate = pair(items.len() + 2 * n + k);
            let cos = (0..items.len())
                .map(|at| {
                    let item = pair(at);
                    [0, 1].map(|a: usize| [0, 1].map(|b: usize| dot(candidate[a], item[b])))
                })
                .collect();
            cases.push(Case {
                origin,
                change: row.change.clone(),
                lang,
                cos,
            });
        }
    }
    Ok(cases)
}

fn texts_of(lesson: &Lesson) -> [String; 2] {
    texts(&lesson.description, &lesson.tags, &lesson.content)
}

fn texts(description: &str, tags: &[String], body: &str) -> [String; 2] {
    let mut texts = item_texts(description, tags, body).into_iter();
    [
        texts.next().unwrap_or_default(),
        texts.next().unwrap_or_default(),
    ]
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_threshold_is_the_highest_that_keeps_the_recall() {
        let scores = [0.9, 0.5, 0.8, 0.7, 0.6];
        assert_eq!(threshold_for(&scores, 1.0), Some(0.5));
        assert_eq!(threshold_for(&scores, 0.8), Some(0.6));
        assert_eq!(threshold_for(&scores, 0.75), Some(0.6));
        assert_eq!(threshold_for(&[], 0.98), None);
    }

    #[test]
    fn a_recall_that_rounds_up_in_floating_point_keeps_no_more_than_it_means() {
        let (n, recall) = (100, 0.07_f64);
        assert!(n as f64 * recall > 7.0);
        let scores: Vec<f32> = (0..n).map(|k| 1.0 - k as f32 / 200.0).collect();
        assert_eq!(threshold_for(&scores, recall), Some(scores[6]));
    }

    fn case(origin_cos: f32, others: &[f32]) -> Case {
        let cell = |x: f32| [[x, x], [x, x]];
        let mut cos = vec![cell(origin_cos)];
        cos.extend(others.iter().map(|&x| cell(x)));
        Case {
            origin: 0,
            change: String::new(),
            lang: "en",
            cos,
        }
    }

    #[test]
    fn a_tie_with_the_origin_is_not_first() {
        let cases = [case(0.8, &[0.8]), case(0.8, &[0.7]), case(0.8, &[0.9])];
        let refs: Vec<&Case> = cases.iter().collect();
        assert_eq!(first(&refs, Scheme::AnyPair), 1);
    }

    #[test]
    fn the_origin_is_not_counted_among_the_others() {
        let c = case(0.9, &[0.9, 0.9, 0.1]);
        let m = measure([&c].into_iter(), Scheme::AnyPair, 0.5);
        assert_eq!((m.found, m.others), (1, vec![2]));
    }

    #[test]
    fn halves_keep_clusters_whole_and_balance() {
        let cluster = |ids: &[&str]| ids.iter().map(|&id| id.to_owned()).collect::<Vec<_>>();
        let [a, b] = halves(vec![
            cluster(&["x"]),
            cluster(&["a", "b", "c"]),
            cluster(&["d", "e"]),
        ]);
        assert_eq!(a, cluster(&["a", "b", "c"]).into_iter().collect());
        assert_eq!(b, cluster(&["d", "e", "x"]).into_iter().collect());
    }

    #[test]
    fn each_scheme_combines_the_four_cosines() {
        let cos = [[0.2, 0.9], [0.4, 0.6]];
        let expected = [0.9, 0.6, 0.4, 0.2, 0.6];
        for (scheme, expected) in SCHEMES.into_iter().zip(expected) {
            assert!(
                (scheme.similarity(cos) - expected).abs() < 1e-6,
                "{scheme:?}"
            );
        }
    }
}
