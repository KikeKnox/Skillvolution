//! Smoke tests for the four candidate models. They download the models into the Hugging Face
//! cache and read the local `eval-data/items.json` snapshot, so they only run with `--ignored`.

use serde_json::Value;
use skillvolution_system1::model::{
    Embedder, Scorer, e5, fetch, granite, gte_reranker, qwen3_reranker,
};

const QUERY: &str = "repartition a DuckDB ETL into hive shards to avoid OOM";
const RELEVANT_ID: &str = "duckdb-partition-by-shard-dataset-build";
const UNRELATED_ID: &str = "rustls-tls-e2e-self-signed-root-anchor";

/// The vault data is private and never committed, so the texts come from the local snapshot.
fn description(id: &str) -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../eval-data/items.json");
    let items: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let item = items.iter().find(|item| item["id"] == id).unwrap();
    item["description"].as_str().unwrap().to_string()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn assert_paraphrase_is_closer(name: &str, embedder: &dyn Embedder) {
    let (relevant, unrelated) = (description(RELEVANT_ID), description(UNRELATED_ID));
    let query = embedder.embed_query(QUERY).unwrap();
    let docs = embedder.embed(&[&relevant, &unrelated]).unwrap();
    let (close, far) = (dot(&query, &docs[0]), dot(&query, &docs[1]));
    assert!(close > far, "{name}: relevant {close} <= unrelated {far}");
}

fn assert_relevant_scores_higher(name: &str, scorer: &dyn Scorer) {
    let (relevant, unrelated) = (description(RELEVANT_ID), description(UNRELATED_ID));
    let scores = scorer.score(QUERY, &[&relevant, &unrelated]).unwrap();
    assert!(
        scores[0] > scores[1],
        "{name}: relevant {} <= unrelated {}",
        scores[0],
        scores[1]
    );
}

#[test]
#[ignore]
fn each_embedder_puts_a_paraphrase_closer_than_an_unrelated_text() {
    let e5 = e5::E5::load(&fetch(e5::REPO).unwrap()).unwrap();
    assert_paraphrase_is_closer("e5", &e5);
    drop(e5);
    let granite = granite::Granite::load(&fetch(granite::REPO).unwrap()).unwrap();
    assert_paraphrase_is_closer("granite", &granite);
}

#[test]
#[ignore]
fn each_reranker_scores_a_relevant_pair_above_an_unrelated_one() {
    let gte = gte_reranker::GteReranker::load(&fetch(gte_reranker::REPO).unwrap()).unwrap();
    assert_relevant_scores_higher("gte", &gte);
    drop(gte);
    let qwen3 = qwen3_reranker::Qwen3Reranker::load(&fetch(qwen3_reranker::REPO).unwrap()).unwrap();
    assert_relevant_scores_higher("qwen3", &qwen3);
}
