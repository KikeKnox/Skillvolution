//! Measures one System 1 candidate model on real item descriptions: load time, the first call,
//! the p50/p95 of later calls and memory. Prints one JSON line. For embedders the timed call
//! embeds only the query, since item vectors are cached; `docs_ms` is the one-time cost of
//! embedding the documents.

use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use serde_json::json;
use skillvolution_system1::model::{
    Embedder, Scorer, e5, fetch, granite, gte_reranker, qwen3_reranker,
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

/// A realistic next-steps description to score the items against.
const QUERY: &str = "repartition a DuckDB ETL into hive shards to avoid OOM";

#[derive(Parser)]
#[command(about = "Benchmarks a System 1 candidate model on the CPU")]
struct Args {
    #[arg(long, value_enum)]
    model: ModelName,
    /// The item snapshot written by `skillvolution-eval snapshot`.
    #[arg(long)]
    items: PathBuf,
    /// Item descriptions per call.
    #[arg(long, default_value_t = 25)]
    pairs: usize,
    /// Timed calls after the first one.
    #[arg(long, default_value_t = 30)]
    runs: usize,
    /// CPU threads for candle (default: all cores).
    #[arg(long)]
    threads: Option<usize>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModelName {
    E5,
    Granite,
    Gte,
    Qwen3,
}

enum Model {
    Embedder(Box<dyn Embedder>),
    Scorer(Box<dyn Scorer>),
}

impl ModelName {
    fn repo(self) -> &'static str {
        match self {
            Self::E5 => e5::REPO,
            Self::Granite => granite::REPO,
            Self::Gte => gte_reranker::REPO,
            Self::Qwen3 => qwen3_reranker::REPO,
        }
    }
}

impl Model {
    fn load(name: ModelName, repo_dir: &Path) -> Result<Self> {
        Ok(match name {
            ModelName::E5 => Self::Embedder(Box::new(e5::E5::load(repo_dir)?)),
            ModelName::Granite => Self::Embedder(Box::new(granite::Granite::load(repo_dir)?)),
            ModelName::Gte => Self::Scorer(Box::new(gte_reranker::GteReranker::load(repo_dir)?)),
            ModelName::Qwen3 => {
                Self::Scorer(Box::new(qwen3_reranker::Qwen3Reranker::load(repo_dir)?))
            }
        })
    }
}

#[derive(Deserialize)]
struct Item {
    description: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(threads) = args.threads {
        // SAFETY: nothing else runs yet; candle reads the variable when it first sizes its pool.
        unsafe { std::env::set_var("RAYON_NUM_THREADS", threads.to_string()) };
    }
    let name = args
        .model
        .to_possible_value()
        .context("model without a name")?
        .get_name()
        .to_string();
    let items: Vec<Item> =
        serde_json::from_str(&std::fs::read_to_string(&args.items).context("reading items")?)?;
    ensure!(items.len() >= args.pairs, "only {} items", items.len());
    let docs: Vec<&str> = items[..args.pairs]
        .iter()
        .map(|item| item.description.as_str())
        .collect();

    // The download (first run only) is kept out of `load_ms`.
    let repo_dir = fetch(args.model.repo())?;
    let start = Instant::now();
    let model = Model::load(args.model, &repo_dir)?;
    let load_ms = elapsed_ms(start);

    let mut report = json!({ "model": name, "load_ms": load_ms });
    let ok = match &model {
        Model::Embedder(embedder) => {
            // Item vectors are cached, so a search embeds only the query...
            let (first_ms, times, query_ok) =
                time_calls(args.runs, || Ok(all_finite(&embedder.embed_query(QUERY)?)))?;
            // ...and embedding the documents is the one-time cost of filling that cache.
            let start = Instant::now();
            let vectors = embedder.embed(&docs)?;
            report["first_call_ms"] = json!(first_ms);
            report["query_p50_ms"] = json!(percentile(&times, 0.50));
            report["query_p95_ms"] = json!(percentile(&times, 0.95));
            report["docs_ms"] = json!(elapsed_ms(start));
            ensure!(vectors.len() == docs.len(), "{} vectors", vectors.len());
            query_ok && vectors.iter().all(|vector| all_finite(vector))
        }
        Model::Scorer(scorer) => {
            let (first_ms, times, ok) = time_calls(args.runs, || {
                let scores = scorer.score(QUERY, &docs)?;
                ensure!(scores.len() == docs.len(), "{} scores", scores.len());
                Ok(all_finite(&scores))
            })?;
            report["first_call_ms"] = json!(first_ms);
            report["p50_ms"] = json!(percentile(&times, 0.50));
            report["p95_ms"] = json!(percentile(&times, 0.95));
            ok
        }
    };
    report["hwm_mb"] = json!(proc_status_mb("VmHWM"));
    report["rss_anon_mb"] = json!(proc_status_mb("RssAnon"));
    report["ok"] = json!(ok);
    println!("{report}");
    Ok(())
}

/// Times `call` once cold and then `runs` more times. Returns the cold time, the sorted later
/// times and whether every call reported a sane output.
fn time_calls(
    runs: usize,
    mut call: impl FnMut() -> Result<bool>,
) -> Result<(f64, Vec<f64>, bool)> {
    let start = Instant::now();
    let mut ok = call()?;
    let first_ms = elapsed_ms(start);
    let mut times = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        ok &= call()?;
        times.push(elapsed_ms(start));
    }
    times.sort_by(f64::total_cmp);
    Ok((first_ms, times, ok))
}

fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|value| value.is_finite())
}

fn elapsed_ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

/// Nearest-rank percentile of sorted values; `None` when there are none.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted.get(rank.max(1) - 1).copied()
}

/// A memory figure from `/proc/self/status` in MiB: `VmHWM` is the peak resident set, which
/// counts the memory-mapped weight file; `RssAnon` is the current anonymous (heap) memory.
/// `None` where `/proc` is not available.
fn proc_status_mb(key: &str) -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
    let kib: f64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some((kib / 1024.0).round())
}
