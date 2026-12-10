use skillvolution_eval::data::{GoldEntry, Query};
use skillvolution_eval::metrics::{Prediction, ece, exact_vector, paired_bootstrap, report};
use std::collections::{BTreeMap, BTreeSet};

fn gold(entries: &[(&str, Option<&[&str]>)]) -> BTreeMap<String, GoldEntry> {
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

fn query(qid: &str, lang: &str) -> Query {
    Query {
        qid: qid.into(),
        query: String::new(),
        lang: lang.into(),
    }
}

fn pred(qid: &str, ids: &[&str]) -> Prediction {
    Prediction {
        qid: qid.into(),
        ids: ids.iter().map(|id| id.to_string()).collect(),
        scores: None,
    }
}

fn unseen(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn exact_match_needs_the_same_set() {
    let gold = gold(&[("q1", Some(&["a", "b"])), ("q2", Some(&["a", "b"]))]);
    let preds = [pred("q1", &["b", "a"]), pred("q2", &["a"])];
    assert_eq!(exact_vector(&gold, &preds), [1.0, 0.0]);
}

#[test]
fn an_empty_prediction_on_a_negative_is_exact() {
    let gold = gold(&[("n1", Some(&[]))]);
    let queries = [query("n1", "en")];
    let r = report(&gold, &[pred("n1", &[])], &queries, &unseen(&[]));
    assert_eq!(r.exact_all, 1.0);
    assert_eq!(r.negatives.n, 1);
    assert_eq!(r.negatives.fp_rate, 0.0);
}

#[test]
fn any_item_on_a_negative_is_a_false_positive() {
    let gold = gold(&[("n1", Some(&[])), ("n2", Some(&[])), ("n3", Some(&[]))]);
    let queries = [query("n1", "es"), query("n2", "es"), query("n3", "en")];
    let preds = [pred("n1", &["a"]), pred("n2", &[]), pred("n3", &["a", "b"])];
    let r = report(&gold, &preds, &queries, &unseen(&[]));
    assert!((r.negatives.fp_rate - 2.0 / 3.0).abs() < 1e-9);
    assert_eq!(r.negatives.fp_rate_es, 0.5);
}

#[test]
fn each_language_gets_its_exact_set_and_false_positives() {
    let gold = gold(&[
        ("e1", Some(&["a"])),
        ("e2", Some(&[])),
        ("e3", Some(&[])),
        ("m1", Some(&["a"])),
    ]);
    let queries = [
        query("e1", "en"),
        query("e2", "en"),
        query("e3", "en"),
        query("m1", "mix"),
    ];
    let preds = [
        pred("e1", &["a"]),
        pred("e2", &["a"]),
        pred("e3", &[]),
        pred("m1", &[]),
    ];
    let r = report(&gold, &preds, &queries, &unseen(&[]));
    let en = &r.languages["en"];
    assert_eq!((en.n, en.negatives), (3, 2));
    assert!((en.exact - 2.0 / 3.0).abs() < 1e-9);
    assert_eq!(en.fp_rate, 0.5);
    let mix = &r.languages["mix"];
    assert_eq!((mix.n, mix.exact, mix.negatives), (1, 0.0, 0));
    assert!(!r.languages.contains_key("es"));
}

#[test]
fn recall_counts_every_suggestion_without_a_top_k_cut() {
    let gold = gold(&[
        ("q1", Some(&["a", "b"])),
        ("q2", Some(&["c"])),
        ("n1", Some(&[])),
    ]);
    let queries = [query("q1", "en"), query("q2", "en"), query("n1", "en")];
    // "b" is fifth, past any k = 3 cut; extra suggestions cost recall nothing.
    let preds = [
        pred("q1", &["x", "y", "z", "a", "b"]),
        pred("q2", &[]),
        pred("n1", &["a"]),
    ];
    let en = &report(&gold, &preds, &queries, &unseen(&[])).languages["en"];
    assert_eq!(en.positives, 2);
    assert_eq!(en.recall, 0.5);
    assert_eq!(en.complete, 0.5);
}

#[test]
fn disputed_queries_are_left_out_and_counted() {
    let gold = gold(&[("q1", Some(&["a"])), ("q2", None)]);
    let queries = [query("q1", "en"), query("q2", "en")];
    let preds = [pred("q1", &["a"]), pred("q2", &["zzz"])];
    let r = report(&gold, &preds, &queries, &unseen(&[]));
    assert_eq!(r.disputed, 1);
    assert_eq!(r.exact_all, 1.0);
    assert_eq!(r.seen.n, 1);
}

#[test]
fn positives_land_in_unseen_when_any_gold_item_is_unseen() {
    let gold = gold(&[("q1", Some(&["a", "u"])), ("q2", Some(&["a"]))]);
    let queries = [query("q1", "en"), query("q2", "en")];
    let preds = [pred("q1", &["a", "u"]), pred("q2", &[])];
    let r = report(&gold, &preds, &queries, &unseen(&["u"]));
    assert_eq!((r.unseen.n, r.unseen.exact), (1, 1.0));
    assert_eq!((r.seen.n, r.seen.exact), (1, 0.0));
}

#[test]
fn ranking_metrics_follow_the_order_of_the_ids() {
    let gold = gold(&[("q1", Some(&["a", "b"]))]);
    let queries = [query("q1", "en")];
    // The relevant items come second and fourth.
    let preds = [pred("q1", &["x", "a", "y", "b"])];
    let r = report(&gold, &preds, &queries, &unseen(&[]));
    assert_eq!(r.seen.recall, 0.5); // "b" is fourth, past k = 3
    assert_eq!(r.seen.completeness, 0.0);
    let dcg = 1.0 / 3f64.log2() + 1.0 / 5f64.log2();
    let ideal = 1.0 + 1.0 / 3f64.log2();
    assert!((r.seen.ndcg - dcg / ideal).abs() < 1e-9);
}

#[test]
fn ece_of_perfectly_calibrated_scores_is_zero() {
    let mut samples = vec![(0.9, true); 9];
    samples.push((0.9, false));
    assert!(ece(&samples).abs() < 1e-6);
    assert!((ece(&[(0.9, false)]) - 0.9).abs() < 1e-6);
}

#[test]
fn bootstrap_is_deterministic_for_the_seed() {
    let a: Vec<f64> = (0..40).map(|i| f64::from(i % 3 == 0)).collect();
    let b: Vec<f64> = (0..40).map(|i| f64::from(i % 5 == 0)).collect();
    let first = paired_bootstrap(&a, &b);
    let second = paired_bootstrap(&a, &b);
    assert_eq!(first, second);
    assert!(first.low <= first.mean && first.mean <= first.high);
}
