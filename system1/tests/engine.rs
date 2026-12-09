//! The real scorer on the real model. Needs the model in the Hugging Face cache (any earlier
//! run of the stage 1 benchmark leaves it there), so these tests are `#[ignore]`.

use skillvolution_system1::{
    cache::{ITEM_TEXT_VERSION, VectorCache},
    daemon::ItemScorer,
    engine::ModelScorer,
    fetch::{MODEL, fetch},
    protocol::{ItemRef, ItemText, Kind},
};
use std::{path::PathBuf, time::Duration};
use tempfile::TempDir;

fn hf_snapshot() -> PathBuf {
    let home = std::env::var("HOME").unwrap();
    let repo = format!("models--{}", MODEL.repo.replace('/', "--"));
    PathBuf::from(home)
        .join(".cache/huggingface/hub")
        .join(repo)
        .join("snapshots")
        .join(MODEL.revision)
}

fn item(id: &str, text: &str) -> (ItemRef, ItemText) {
    let hash = format!("hash-{id}-{text}");
    let item = ItemRef {
        id: id.into(),
        version: 1,
        hash: hash.clone(),
    };
    (
        item,
        ItemText {
            hash,
            text: text.into(),
        },
    )
}

fn wait_until_ready(scorer: &ModelScorer) {
    for _ in 0..600 {
        if scorer.ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the model never became ready");
}

#[test]
fn without_the_model_the_scorer_is_never_ready_and_refuses_to_score() {
    let home = TempDir::new().unwrap();
    let cache =
        VectorCache::open(&home.path().join("cache"), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let scorer = ModelScorer::start(&MODEL, home.path().join("models/none"), cache).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!scorer.ready());
    assert!(scorer.score("query", &[], Kind::Skill).is_err());
}

#[test]
#[ignore = "needs the granite model in the Hugging Face cache"]
fn the_duckdb_query_scores_its_skill_above_an_unrelated_one() {
    let home = TempDir::new().unwrap();
    let models = home.path().join("models");
    let dir = fetch(&MODEL, &models, Some(&hf_snapshot())).unwrap();
    let cache =
        VectorCache::open(&home.path().join("cache"), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let scorer = ModelScorer::start(&MODEL, dir, cache).unwrap();
    wait_until_ready(&scorer);

    let (duckdb, duckdb_text) = item(
        "duckdb",
        "Query CSV and Parquet files with DuckDB SQL. analytics, sql, parquet",
    );
    let (baking, baking_text) = item(
        "baking",
        "Bake sourdough bread at home with a dutch oven. cooking, bread",
    );
    let items = [duckdb, baking];
    assert_eq!(scorer.missing(&items).len(), 2);
    scorer.add_texts(vec![duckdb_text, baking_text]);
    assert!(scorer.missing(&items).is_empty());

    let scores = scorer
        .score(
            "Run SQL over a large parquet file to summarize sales",
            &items,
            Kind::Skill,
        )
        .unwrap();
    assert_eq!(scores[0].0, "duckdb");
    assert!(scores[0].1 > scores[1].1, "{scores:?}");
    assert!(scores.iter().all(|(_, p)| (0.0..=1.0).contains(p)));
}

#[test]
#[ignore = "needs the granite model in the Hugging Face cache"]
fn an_item_sent_as_two_texts_gets_one_score_that_follows_its_better_text() {
    let home = TempDir::new().unwrap();
    let models = home.path().join("models");
    let dir = fetch(&MODEL, &models, Some(&hf_snapshot())).unwrap();
    let cache =
        VectorCache::open(&home.path().join("cache"), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let scorer = ModelScorer::start(&MODEL, dir, cache).unwrap();
    wait_until_ready(&scorer);
    let (head, head_text) = item("both", "Bake sourdough bread at home. cooking, bread");
    let (body, body_text) = item("both", "Query CSV and Parquet files with DuckDB SQL");
    let (other, other_text) = item("other", "Bake sourdough bread at home. cooking, bread");
    let refs = [head.clone(), other, body.clone()];
    scorer.add_texts(vec![head_text, other_text, body_text]);

    let query = "Run SQL over a large parquet file to summarize sales";
    let scores = scorer.score(query, &refs, Kind::Skill).unwrap();
    assert_eq!(scores.len(), 2, "{scores:?}");
    assert_eq!(
        (scores[0].0.as_str(), scores[1].0.as_str()),
        ("both", "other")
    );
    // "both" has a text about the query, "other" only the unrelated one.
    assert!(scores[0].1 > scores[1].1, "{scores:?}");
}

#[test]
#[ignore = "needs the granite model in the Hugging Face cache"]
fn the_chunks_of_a_query_embedded_in_one_batch_score_as_alone() {
    let home = TempDir::new().unwrap();
    let models = home.path().join("models");
    let dir = fetch(&MODEL, &models, Some(&hf_snapshot())).unwrap();
    let cache =
        VectorCache::open(&home.path().join("cache"), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let scorer = ModelScorer::start(&MODEL, dir, cache).unwrap();
    wait_until_ready(&scorer);
    let (duckdb, duckdb_text) = item(
        "duckdb",
        "Query CSV and Parquet files with DuckDB SQL. analytics, sql, parquet",
    );
    scorer.add_texts(vec![duckdb_text]);
    let items = [duckdb];

    // Lines of very different lengths, so the batch pads the short one.
    let short = "Bake bread";
    let long = "Run SQL over a large parquet file to summarize the sales of every region by month";
    let batched = scorer
        .raw_scores(&format!("1. {short}\n2. {long}"), &items)
        .unwrap()[0]
        .1;
    let alone = [short, long].map(|line| scorer.raw_scores(line, &items).unwrap()[0].1);
    let best_alone = alone[0].max(alone[1]);
    assert!(batched >= best_alone - 1e-4, "{batched} < {alone:?}");
}

#[test]
#[ignore = "needs the granite model in the Hugging Face cache"]
fn a_scorer_started_before_the_model_is_fetched_becomes_ready_once_it_is() {
    let home = TempDir::new().unwrap();
    let cache =
        VectorCache::open(&home.path().join("cache"), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let models = home.path().join("models");
    let scorer = ModelScorer::start(&MODEL, MODEL.dir(&models), cache).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!scorer.ready());
    fetch(&MODEL, &models, Some(&hf_snapshot())).unwrap();
    wait_until_ready(&scorer);
}
