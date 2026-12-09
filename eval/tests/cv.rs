use skillvolution_eval::{
    cv::{CvData, CvMetrics, evaluate_config, folds, pick_threshold, report_selection, select},
    data::{Gold, GoldEntry, Query, SplitFile},
    items::Item,
    metrics::Prediction,
    variants::TextVariant,
};
use skillvolution_system1::features::{Feature, ItemSignals};

const SEED: u64 = 20261209;

fn gold(entries: &[(&str, Option<&[&str]>)]) -> Gold {
    entries
        .iter()
        .map(|(qid, ids)| {
            let entry = GoldEntry {
                gold: ids.map(|ids| ids.iter().map(|id| id.to_string()).collect()),
                disputed: Vec::new(),
            };
            (qid.to_string(), entry)
        })
        .collect()
}

fn query(qid: &str) -> Query {
    Query {
        qid: qid.into(),
        query: String::new(),
        lang: "en".into(),
    }
}

fn split(unseen: &[&str], clusters: &[&[&str]]) -> SplitFile {
    SplitFile {
        unseen: unseen.iter().map(|id| id.to_string()).collect(),
        clusters: clusters
            .iter()
            .map(|ids| ids.iter().map(|id| id.to_string()).collect())
            .collect(),
    }
}

fn item(id: &str) -> Item {
    Item {
        id: id.into(),
        version: 1,
        kind: "skill".into(),
        builtin: false,
        description: String::new(),
        tags: Vec::new(),
        content: String::new(),
        content_sha256: String::new(),
    }
}

#[test]
fn positives_follow_their_cluster_and_multi_cluster_ones_are_excluded() {
    let split = split(&["u"], &[&["a", "b"], &["u"], &["c"]]);
    let gold = gold(&[
        ("q1", Some(&["a"])),
        ("q2", Some(&["c"])),
        ("q3", Some(&["b", "a"])),
        ("q4", Some(&["a", "c"])),
        ("q5", Some(&["u"])),
        ("q6", None),
    ]);
    let queries: Vec<Query> = ["q1", "q2", "q3", "q4", "q5", "q6"]
        .into_iter()
        .map(query)
        .collect();

    let folds = folds(&split, &gold, &queries, SEED);

    // The cluster holding an unseen item is no fold.
    assert_eq!(folds.count, 2);
    assert_eq!(folds.of.get("q1"), Some(&0));
    assert_eq!(folds.of.get("q2"), Some(&1));
    assert_eq!(folds.of.get("q3"), Some(&0));
    for qid in ["q4", "q5", "q6"] {
        assert!(!folds.of.contains_key(qid), "{qid} has no fold");
    }
    let excluded: Vec<&str> = folds.excluded.iter().map(|(qid, _)| qid.as_str()).collect();
    assert_eq!(excluded, ["q4", "q5"]);
}

#[test]
fn negatives_are_spread_deterministically_and_row_order_does_not_matter() {
    let split = split(&[], &[&["a"], &["b"], &["c"]]);
    let qids: Vec<String> = (0..10).map(|i| format!("n{i}")).collect();
    let entries: Vec<(&str, Option<&[&str]>)> = qids
        .iter()
        .map(|qid| (qid.as_str(), Some(&[][..])))
        .collect();
    let gold = gold(&entries);
    let queries: Vec<Query> = qids.iter().map(|qid| query(qid)).collect();
    let reversed: Vec<Query> = qids.iter().rev().map(|qid| query(qid)).collect();

    let folds_once = folds(&split, &gold, &queries, SEED);
    assert_eq!(folds_once, folds(&split, &gold, &queries, SEED));
    assert_eq!(folds_once, folds(&split, &gold, &reversed, SEED));

    let mut sizes = vec![0; 3];
    for &fold in folds_once.of.values() {
        sizes[fold] += 1;
    }
    assert_eq!(sizes, [4, 3, 3]);
}

#[test]
fn threshold_pick_respects_the_fp_limit_and_prefers_the_higher_on_ties() {
    let prediction = |qid: &str, scored: &[(&str, f32)]| Prediction {
        qid: qid.into(),
        ids: scored.iter().map(|(id, _)| id.to_string()).collect(),
        scores: Some(scored.iter().map(|&(_, p)| p).collect()),
    };
    let mut entries: Vec<(String, Vec<&str>)> = vec![
        ("p1".into(), vec!["a"]),
        ("p2".into(), vec!["b"]),
        ("p3".into(), vec!["c"]),
        ("p4".into(), vec!["d"]),
    ];
    let mut oof = vec![
        prediction("p1", &[("a", 0.9), ("x", 0.3)]),
        prediction("p2", &[("b", 0.6), ("x", 0.2)]),
        prediction("p3", &[("c", 0.45), ("x", 0.1)]),
        prediction("p4", &[("d", 0.4), ("x", 0.05)]),
        prediction("n0", &[("x", 0.8)]),
        prediction("n1", &[("x", 0.5)]),
    ];
    for i in 0..20 {
        entries.push((format!("n{i}"), vec![]));
        if i >= 2 {
            oof.push(prediction(&format!("n{i}"), &[("x", 0.1)]));
        }
    }
    let gold_entries: Vec<(&str, Option<&[&str]>)> = entries
        .iter()
        .map(|(qid, ids)| (qid.as_str(), Some(ids.as_slice())))
        .collect();
    let gold = gold(&gold_entries);
    let queries: Vec<Query> = entries.iter().map(|(qid, _)| query(qid)).collect();

    // 0.35-0.40 finds every positive but has two false positives in 20 negatives (10 %);
    // 0.55, 0.60, 0.85 and 0.90 tie on 21 of 24 within the 5 % limit.
    assert_eq!(pick_threshold(&gold, &queries, &oof), Some(0.9));

    // A negative scored at 0.99 by two queries is a false positive at every threshold.
    oof[4] = prediction("n0", &[("x", 0.99)]);
    oof[5] = prediction("n1", &[("x", 0.99)]);
    assert_eq!(pick_threshold(&gold, &queries, &oof), None);
}

fn metrics(exact_all: f64) -> CvMetrics {
    CvMetrics {
        threshold: Some(0.7),
        exact_all,
        exact_pos: 0.0,
        fp: 0.0,
        ece: 0.0,
        hook_exact_pos: 0.0,
        hook_fp: 0.0,
    }
}

fn discarded() -> CvMetrics {
    CvMetrics {
        threshold: None,
        ..metrics(0.99)
    }
}

#[test]
fn select_keeps_t0_and_cos_when_nothing_gains_a_point() {
    let selection = select(|variant, features| {
        let base = match variant {
            TextVariant::T0 => 0.600,
            TextVariant::T1 => 0.605,
            TextVariant::T2 => 0.609,
            TextVariant::T3 => 0.550,
        };
        Ok(metrics(base + 0.009 * (features.len() - 1) as f64))
    })
    .unwrap();
    let chosen = selection.chosen.as_ref().unwrap();
    assert_eq!(chosen.variant, TextVariant::T0);
    assert_eq!(chosen.features, [Feature::Cos]);
    assert_eq!(chosen.metrics.exact_all, 0.600);
    // Four variants, then one round over the four other features.
    assert_eq!(selection.log.len(), 8);
}

#[test]
fn select_prefers_the_simpler_variant_within_a_point() {
    // T2 beats T0 by 2 points, but T1 is within a point of T2 and simpler.
    let selection = select(|variant, features| {
        Ok(match (variant, features.len()) {
            (TextVariant::T0, _) => metrics(0.600),
            (TextVariant::T1, _) => metrics(0.615),
            (TextVariant::T2, 1) => metrics(0.620),
            (TextVariant::T3, _) => discarded(),
            _ => metrics(0.0),
        })
    })
    .unwrap();
    assert_eq!(selection.chosen.unwrap().variant, TextVariant::T1);
}

#[test]
fn select_adds_a_feature_only_when_it_gains_a_point() {
    use Feature::{Bm25Rel, Cos, CosMean, GapBest, Margin};
    let selection = select(|variant, features| {
        if variant != TextVariant::T0 {
            return Ok(metrics(0.5));
        }
        Ok(match features {
            [Cos] => metrics(0.600),
            [Cos, GapBest] => metrics(0.620),
            [Cos, Margin] => metrics(0.605),
            // Best of the round, but over the FP limit.
            [Cos, CosMean] => discarded(),
            [Cos, Bm25Rel] => metrics(0.615),
            [Cos, GapBest, Margin] => metrics(0.625),
            [Cos, GapBest, CosMean] => metrics(0.629),
            [Cos, GapBest, Bm25Rel] => metrics(0.6295),
            other => panic!("unexpected {other:?}"),
        })
    })
    .unwrap();
    let chosen = selection.chosen.as_ref().unwrap();
    assert_eq!(chosen.variant, TextVariant::T0);
    assert_eq!(chosen.features, [Cos, GapBest]);
    assert_eq!(chosen.metrics.exact_all, 0.620);
    assert_eq!(selection.log.len(), 4 + 4 + 3);
    let discarded_row = selection.log.iter().find(|row| row.contains("CosMean]"));
    assert!(discarded_row.unwrap().contains("| none |"), "{selection:?}");
}

/// Two clusters of two items; each positive's gold scores 0.9 and everything else 0.2.
fn separable() -> (Vec<Vec<ItemSignals>>, CvData) {
    with_cosines(0.9, 0.2)
}

fn with_cosines(gold_cos: f32, other_cos: f32) -> (Vec<Vec<ItemSignals>>, CvData) {
    let items: Vec<Item> = ["a", "b", "c", "d"].into_iter().map(item).collect();
    let mut entries: Vec<(String, Vec<&str>)> = Vec::new();
    for (i, id) in ["a", "b", "c", "d"]
        .into_iter()
        .cycle()
        .take(12)
        .enumerate()
    {
        entries.push((format!("p{i:02}"), vec![id]));
    }
    for i in 0..8 {
        entries.push((format!("n{i}"), vec![]));
    }
    let signals = entries
        .iter()
        .map(|(_, gold_ids)| {
            items
                .iter()
                .map(|item| ItemSignals {
                    chunk_cos: vec![if gold_ids.contains(&item.id.as_str()) {
                        gold_cos
                    } else {
                        other_cos
                    }],
                    bm25: 0.0,
                })
                .collect()
        })
        .collect();
    let gold_entries: Vec<(&str, Option<&[&str]>)> = entries
        .iter()
        .map(|(qid, ids)| (qid.as_str(), Some(ids.as_slice())))
        .collect();
    let gold = gold(&gold_entries);
    let queries: Vec<Query> = entries.iter().map(|(qid, _)| query(qid)).collect();
    let split = split(&[], &[&["a", "b"], &["c", "d"]]);
    let folds = folds(&split, &gold, &queries, SEED);
    let hook = queries
        .iter()
        .map(|q| Prediction {
            qid: q.qid.clone(),
            ids: Vec::new(),
            scores: None,
        })
        .collect();
    let data = CvData {
        items,
        queries,
        gold,
        folds,
        hook,
    };
    (signals, data)
}

#[test]
fn separable_signals_are_found_out_of_fold_and_survive_dropping_half() {
    let (signals, data) = separable();
    for drop_half in [false, true] {
        let m =
            evaluate_config(&signals, TextVariant::T0, &data, &[Feature::Cos], drop_half).unwrap();
        assert!(m.threshold.is_some(), "{m:?}");
        assert_eq!(m.exact_all, 1.0, "{m:?}");
        assert_eq!(m.exact_pos, 1.0, "{m:?}");
        assert_eq!(m.fp, 0.0, "{m:?}");
        // The hook suggests nothing: every negative right, every positive wrong.
        assert_eq!(m.hook_exact_pos, 0.0, "{m:?}");
        assert_eq!(m.hook_fp, 0.0, "{m:?}");
    }
}

#[test]
fn queries_without_a_fold_are_not_scored() {
    let (signals, mut data) = separable();
    // Make one positive disputed: it leaves the folds and every metric.
    data.gold.get_mut("p00").unwrap().gold = None;
    let split = split(&[], &[&["a", "b"], &["c", "d"]]);
    data.folds = folds(&split, &data.gold, &data.queries, SEED);
    assert!(!data.folds.of.contains_key("p00"));
    let m = evaluate_config(&signals, TextVariant::T0, &data, &[Feature::Cos], false).unwrap();
    assert_eq!(m.exact_all, 1.0, "{m:?}");
}

#[test]
fn a_config_that_suggests_nothing_still_has_a_finite_ece() {
    // Every item scores the same, so `p` is near the share of gold pairs (15 %) everywhere:
    // any threshold low enough to suggest something fails the FP limit.
    let (signals, data) = with_cosines(0.2, 0.2);
    for drop_half in [false, true] {
        let m =
            evaluate_config(&signals, TextVariant::T0, &data, &[Feature::Cos], drop_half).unwrap();
        assert_eq!((m.exact_pos, m.fp), (0.0, 0.0), "nothing suggested: {m:?}");
        assert!(m.ece.is_finite(), "{m:?}");
        // On every item `p` matches the 15 % of gold pairs. Dropping half the non-gold
        // items doubles that share, so the same `p` is off by 15 points there.
        let expected = if drop_half { 0.15 } else { 0.0 };
        assert!((m.ece - expected).abs() < 0.01, "{m:?}");
    }
}

#[test]
fn with_no_valid_variant_the_report_still_shows_every_measurement() {
    let (_, data) = separable();
    let selection = select(|_, _| Ok(discarded())).unwrap();
    assert!(selection.chosen.is_none());
    assert_eq!(selection.log.len(), 4);

    let report = report_selection(&data, |_, _, _| Ok(discarded())).unwrap();
    for variant in ["T0", "T1", "T2", "T3"] {
        assert!(
            report.contains(&format!("| {variant} | [Cos] | none |")),
            "{report}"
        );
    }
    assert!(
        report.contains("No configuration keeps false positives"),
        "{report}"
    );
    assert!(!report.contains("Step C"), "{report}");
}

#[test]
fn the_report_checks_the_chosen_configuration_with_half_the_items_dropped() {
    let (_, data) = separable();
    let report = report_selection(&data, |_, features, drop_half| {
        Ok(match (features.len(), drop_half) {
            (1, false) => metrics(0.60),
            (1, true) => metrics(0.585),
            _ => metrics(0.0),
        })
    })
    .unwrap();
    assert!(report.contains("## Chosen"), "{report}");
    assert!(report.contains("1.5 points of exact all lost"), "{report}");
    assert!(report.contains(": passes"), "{report}");
    assert!(report.contains("**step C needed**"), "{report}");
}
