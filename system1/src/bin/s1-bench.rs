//! Measures one System 1 candidate model on real item descriptions: load time, the first call,
//! the p50/p95 of later calls and the peak resident memory. Prints one JSON line.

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

    /// One request: embed the query and the documents (the cold-cache case), or score them.
    /// Returns whether the output has one finite result per document.
    fn call(&self, docs: &[&str]) -> Result<bool> {
        let values: Vec<f32> = match self {
            Self::Embedder(embedder) => {
                let query = embedder.embed_query(QUERY)?;
                let vectors = embedder.embed(docs)?;
                ensure!(vectors.len() == docs.len(), "{} vectors", vectors.len());
                query
                    .into_iter()
                    .chain(vectors.into_iter().flatten())
                    .collect()
            }
            Self::Scorer(scorer) => {
                let scores = scorer.score(QUERY, docs)?;
                ensure!(scores.len() == docs.len(), "{} scores", scores.len());
                scores
            }
        };
        Ok(values.iter().all(|value| value.is_finite()))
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

    let start = Instant::now();
    let mut ok = model.call(&docs)?;
    let first_call_ms = elapsed_ms(start);

    let mut times = Vec::with_capacity(args.runs);
    for _ in 0..args.runs {
        let start = Instant::now();
        ok &= model.call(&docs)?;
        times.push(elapsed_ms(start));
    }
    times.sort_by(f64::total_cmp);

    let report = json!({
        "model": name,
        "load_ms": load_ms,
        "first_call_ms": first_call_ms,
        "p50_ms": percentile(&times, 0.50),
        "p95_ms": percentile(&times, 0.95),
        "rss_mb": peak_rss_mb(),
        "ok": ok,
    });
    println!("{report}");
    Ok(())
}

fn elapsed_ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

/// Nearest-rank percentile of sorted values; `None` when there are none.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted.get(rank.max(1) - 1).copied()
}

/// Peak resident memory in MiB (Linux `VmHWM`); `None` where `/proc` is not available.
fn peak_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let kib: f64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some((kib / 1024.0).round())
}
