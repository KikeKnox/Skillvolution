use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use skillvolution_eval::{
    data::load_queries,
    items::{Item, load_items},
    system1_eval::{
        Granite, Similarity, evaluate, fit, fit_calibration, fit_logistic, fit_similarity,
        write_calibration,
    },
    variants::TextVariant,
};
use skillvolution_system1::{
    cache::{ITEM_TEXT_VERSION, VectorCache},
    calibration::Calibration,
    daemon::ItemScorer,
    engine::ModelScorer,
    features::{Feature, Head, ItemSignals},
    fetch::MODEL,
    paths::system1_dir,
    protocol::{ItemRef, ItemText, Kind, item_texts},
};
use std::{
    fs,
    path::{Path, PathBuf},
    thread::sleep,
    time::Duration,
};

/// The share of the query's long words that appear in the item text: no model needed.
struct WordOverlap;

impl Similarity for WordOverlap {
    fn similarities(&self, query: &str, texts: &[String]) -> anyhow::Result<Vec<f32>> {
        let words: Vec<String> = query
            .split_whitespace()
            .filter(|w| w.len() > 3)
            .map(str::to_lowercase)
            .collect();
        Ok(texts
            .iter()
            .map(|text| {
                let text = text.to_lowercase();
                let hits = words.iter().filter(|w| text.contains(w.as_str())).count();
                hits as f32 / words.len().max(1) as f32
            })
            .collect())
    }
}

fn item(id: &str, builtin: bool, description: &str, tags: &[&str]) -> Value {
    let content = format!(
        "## When to use\nBody for {id}\n## Procedure\n1. Apply it.\n## Pitfalls\n- None.\n## Verification\nRe-run.\n"
    );
    json!({
        "id": id, "version": 1, "kind": if builtin { "agent" } else { "skill" },
        "builtin": builtin, "description": description, "tags": tags,
        "content_sha256": format!("{:x}", Sha256::digest(&content)), "content": content,
    })
}

fn write_jsonl(path: &Path, rows: &[(&str, &str)]) {
    let lines: Vec<String> = rows
        .iter()
        .map(|(qid, query)| json!({"qid": qid, "query": query, "lang": "en"}).to_string())
        .collect();
    fs::write(path, lines.join("\n")).unwrap();
}

fn data_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let items = [
        item(
            "docker-healthchecks",
            false,
            "Use when a docker compose service needs healthcheck and restart tuning",
            &["docker", "compose", "healthcheck"],
        ),
        item(
            "sqlite-migrations",
            false,
            "Use when changing a sqlite schema with versioned migrations",
            &["sqlite", "migrations", "schema"],
        ),
        item(
            "legacy-agent",
            true,
            "Snapshot item from before the built-ins were retired",
            &[],
        ),
    ];
    fs::write(path("items.json"), serde_json::to_string(&items).unwrap()).unwrap();
    fs::write(
        path("split.json"),
        json!({"seed": 1, "unseen": ["sqlite-migrations"], "clusters": []}).to_string(),
    )
    .unwrap();
    write_jsonl(
        &path("calibration.v1.jsonl"),
        &[
            ("c1", "docker compose healthcheck restart tuning"),
            ("c2", "sqlite schema versioned migrations"),
            ("c3", "recipe for a chocolate cake with frosting"),
            ("c4", "disputed docker question"),
        ],
    );
    write_jsonl(
        &path("test.v1.jsonl"),
        &[
            ("t1", "tune docker compose healthcheck and restart"),
            ("t2", "versioned sqlite schema migrations please"),
            ("t3", "how to bake sourdough bread"),
        ],
    );
    let gold = json!({
        "c1": {"gold": ["docker-healthchecks"], "disputed": []},
        "c2": {"gold": ["sqlite-migrations"], "disputed": []},
        "c3": {"gold": [], "disputed": []},
        "c4": {"gold": null, "disputed": ["docker-healthchecks"]},
        "t1": {"gold": ["docker-healthchecks"], "disputed": []},
        "t2": {"gold": ["sqlite-migrations"], "disputed": []},
        "t3": {"gold": [], "disputed": []},
    });
    fs::write(path("gold.v1.json"), gold.to_string()).unwrap();
    dir
}

/// A tiny linear congruential generator, so the synthetic data never changes.
fn uniform(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 11) as f64 / (1u64 << 53) as f64
}

#[test]
fn the_logistic_fit_recovers_known_parameters() {
    let (a, b) = (8.0, -4.0);
    let mut state = 7;
    let samples: Vec<(Vec<f64>, bool)> = (0..20_000)
        .map(|_| {
            let x = uniform(&mut state);
            let p = 1.0 / (1.0 + (-(a * x + b)).exp());
            (vec![x], uniform(&mut state) < p)
        })
        .collect();
    let (weights, fitted_b) = fit_logistic(&samples).unwrap();
    let fitted_a = weights[0];
    assert!((fitted_a - a).abs() < 0.5, "a = {fitted_a}");
    assert!((fitted_b - b).abs() < 0.3, "b = {fitted_b}");
}

#[test]
fn the_logistic_fit_stays_finite_on_separable_data() {
    let samples: Vec<(Vec<f64>, bool)> = (0..100)
        .map(|i| {
            if i % 2 == 0 {
                (vec![0.1], false)
            } else {
                (vec![0.9], true)
            }
        })
        .collect();
    let (weights, b) = fit_logistic(&samples).unwrap();
    let a = weights[0];
    assert!(
        a.is_finite() && b.is_finite() && a > 0.0,
        "a = {a}, b = {b}"
    );
    assert!(a < 1000.0, "the ridge penalty keeps a bounded: {a}");
}

#[test]
fn fit_logistic_orders_a_separating_feature_and_stays_finite_on_separable_data() {
    // The first feature separates the labels; the second is noise.
    let mut state = 11;
    let samples: Vec<(Vec<f64>, bool)> = (0..400)
        .map(|i| {
            let label = i % 2 == 1;
            let signal = if label { 0.8 } else { 0.2 } + 0.1 * uniform(&mut state);
            (vec![signal, uniform(&mut state)], label)
        })
        .collect();
    let (weights, bias) = fit_logistic(&samples).unwrap();
    assert!(
        weights.iter().all(|w| w.is_finite()) && bias.is_finite(),
        "{weights:?} {bias}"
    );
    assert!(weights[0] > 0.0, "{weights:?}");
    assert!(weights[0] > 10.0 * weights[1].abs(), "{weights:?}");
    assert!(
        weights[0] < 1000.0,
        "the ridge penalty keeps it bounded: {weights:?}"
    );
}

#[test]
fn the_logistic_fit_refuses_no_samples() {
    assert!(fit_logistic(&[]).is_err());
}

#[test]
fn the_logistic_fit_refuses_non_finite_features() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let samples = vec![(vec![0.2, 0.1], false), (vec![0.9, bad], true)];
        assert!(fit_logistic(&samples).is_err(), "{bad}");
    }
}

#[test]
fn fit_writes_parameters_the_embedded_format_reads() {
    let dir = data_dir();
    let calibration = fit_similarity(dir.path(), &WordOverlap).unwrap();
    assert!(calibration.skills.weights[0] > 0.0, "{calibration:?}");

    let out = dir.path().join("calibration.json");
    write_calibration(&out, &calibration).unwrap();
    let saved: Value = serde_json::from_str(&fs::read_to_string(out).unwrap()).unwrap();
    assert_eq!(saved["fitted"], true);
    assert_eq!(saved["version"], 2);
    for kind in ["skills", "agents"] {
        assert_eq!(saved[kind]["features"], json!(["cos"]));
        assert_eq!(
            saved[kind]["weights"],
            json!([calibration.skills.weights[0]])
        );
        assert_eq!(saved[kind]["bias"], calibration.skills.bias);
    }
}

fn skill(id: &str) -> Item {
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
fn the_agent_head_is_cos_only_whatever_the_skill_head() {
    let items = [skill("a"), skill("b"), skill("c")];
    let cos = |values: [f32; 3]| {
        values.map(|v| ItemSignals {
            chunk_cos: vec![v],
            bm25: 0.0,
        })
    };
    // Two queries whose gold is the best item, one negative: the fit has both classes.
    let signals = [
        cos([0.9, 0.4, 0.3]),
        cos([0.2, 0.8, 0.1]),
        cos([0.3, 0.2, 0.25]),
    ];
    let gold: [&[String]; 3] = [&["a".to_owned()], &["b".to_owned()], &[]];
    let pools: Vec<_> = gold
        .iter()
        .copied()
        .zip(signals.iter().map(|s| s.as_slice()))
        .collect();

    let calibration = fit_calibration(&items, &pools, &[Feature::Cos, Feature::GapBest]).unwrap();
    assert!(calibration.fitted);
    assert_eq!(
        calibration.skills.features,
        [Feature::Cos, Feature::GapBest]
    );
    assert_eq!(calibration.skills.weights.len(), 2);
    assert_eq!(calibration.agents.features, [Feature::Cos]);
    assert_eq!(calibration.agents.weights.len(), 1);
}

#[test]
fn the_fit_uses_the_variant_and_features_it_is_given() {
    let dir = data_dir();
    // One chunk per text, as WordOverlap scores whole texts.
    let chunks = |query: &str, texts: &[String]| {
        let scores = WordOverlap.similarities(query, texts)?;
        Ok(scores.into_iter().map(|score| vec![score]).collect())
    };
    let features = [Feature::Cos, Feature::GapBest];
    let (calibration, skipped) = fit(dir.path(), TextVariant::T2, &features, chunks).unwrap();
    // c2's gold is the unseen item: it stays out of the fit.
    assert_eq!(skipped, 1);
    assert_eq!(calibration.skills.features, features);
    assert_eq!(calibration.agents.features, [Feature::Cos]);
    assert!(calibration.skills.weights[0] > 0.0, "{calibration:?}");
}

#[test]
fn the_fit_refuses_bm25_because_the_daemon_is_never_sent_it() {
    let dir = data_dir();
    let chunks = |_: &str, _: &[String]| -> anyhow::Result<Vec<Vec<f32>>> { unreachable!() };
    let features = [Feature::Cos, Feature::Bm25Rel];
    let error = fit(dir.path(), TextVariant::T2, &features, chunks).unwrap_err();
    assert!(error.to_string().contains("BM25 is not sent"), "{error}");
}

#[test]
fn evaluate_reports_system1_the_baseline_and_the_criteria() {
    let dir = data_dir();
    let head = Head {
        features: vec![Feature::Cos],
        weights: vec![10.0],
        bias: -5.0,
    };
    let calibration = Calibration {
        version: 2,
        fitted: true,
        skills: head.clone(),
        agents: head,
    };
    let report = evaluate(dir.path(), "test", &WordOverlap, &calibration).unwrap();
    assert!(report.contains("## System 1 (test"), "{report}");
    assert!(report.contains("| Queries | 1 | 1 | 1 |"), "{report}");
    assert!(report.contains("Best lexical baseline"), "{report}");
    assert!(report.contains("## Stage 2 criteria"), "{report}");
    // Both positives are found exactly and the negative gets nothing.
    assert!(
        report.contains("| Exact set | 100.0 % | 100.0 % | - |"),
        "{report}"
    );
    assert!(
        report.contains("| False positives | - | - | 0.0 % |"),
        "{report}"
    );
}

#[test]
fn evaluate_refuses_a_head_it_would_score_with_the_wrong_formula() {
    let dir = data_dir();
    let head = Head {
        features: vec![Feature::Cos, Feature::GapBest],
        weights: vec![10.0, 5.0],
        bias: -5.0,
    };
    let calibration = Calibration {
        version: 2,
        fitted: true,
        skills: head.clone(),
        agents: head,
    };
    let err = evaluate(dir.path(), "test", &WordOverlap, &calibration).unwrap_err();
    assert!(err.to_string().contains("cos-only"), "{err}");
}

#[test]
#[ignore = "needs the verified granite model in ~/.skillvolution/system1/models"]
fn granite_scores_a_related_text_above_an_unrelated_one() {
    let model_dir = MODEL.dir(&system1_dir().unwrap().join("models"));
    let granite = Granite::load(&model_dir).unwrap();
    let texts = [
        "Query CSV and Parquet files with DuckDB SQL".to_owned(),
        "Bake sourdough bread at home".to_owned(),
    ];
    let scores = granite
        .similarities("Run SQL over a large parquet file", &texts)
        .unwrap();
    assert!(scores[0] > scores[1], "{scores:?}");
}

/// The granite model: `SYSTEM1_MODEL_DIR`, or the Hugging Face snapshot of the pinned model.
fn model_dir() -> PathBuf {
    std::env::var_os("SYSTEM1_MODEL_DIR").map_or_else(
        || {
            let home = std::env::var("HOME").unwrap();
            let repo = format!("models--{}", MODEL.repo.replace('/', "--"));
            PathBuf::from(home)
                .join(".cache/huggingface/hub")
                .join(repo)
                .join("snapshots")
                .join(MODEL.revision)
        },
        PathBuf::from,
    )
}

#[test]
#[ignore = "needs the granite model and eval-data/ (SYSTEM1_MODEL_DIR overrides the model)"]
fn evaluate_uses_the_production_scores() {
    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../eval-data");
    let items: Vec<Item> = load_items(&data_dir.join("items.json"))
        .unwrap()
        .into_iter()
        .filter(|item| !item.builtin)
        // A debug build embeds slowly: the first items are enough to compare two paths.
        .take(60)
        .collect();
    let queries = load_queries(&data_dir.join("calibration.v1.jsonl")).unwrap();

    // The reference: a scorer of its own, fed as the MCP feeds the daemon.
    let cache_dir = tempfile::tempdir().unwrap();
    let cache = VectorCache::open(cache_dir.path(), &MODEL.id(), ITEM_TEXT_VERSION).unwrap();
    let scorer = ModelScorer::start(&MODEL, model_dir(), cache).unwrap();
    while !scorer.ready() {
        sleep(Duration::from_millis(100));
    }
    let mut refs = Vec::new();
    let mut new_texts = Vec::new();
    for item in &items {
        for text in item_texts(&item.description, &item.tags, &item.content) {
            let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
            refs.push(ItemRef {
                id: item.id.clone(),
                version: item.version,
                hash: hash.clone(),
            });
            new_texts.push(ItemText { hash, text });
        }
    }
    scorer.add_texts(new_texts);

    let granite = Granite::load(&model_dir()).unwrap();
    let head = Calibration::embedded().unwrap().skills;
    for query in queries.iter().take(3) {
        let expected = scorer.score(&query.query, &refs, Kind::Skill).unwrap();
        let actual = granite.probabilities(&query.query, &items, &head).unwrap();
        assert_eq!(actual.len(), expected.len());
        for ((id, p), q) in expected.iter().zip(&actual) {
            assert!((p - q).abs() < 1e-6, "{id}: {p} vs {q}");
        }
    }
}
