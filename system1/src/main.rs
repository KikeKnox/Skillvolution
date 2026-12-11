//! `skillvolution-system1`: the local daemon that scores vault items for a task description.

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use skillvolution_system1::{
    daemon::{self, ItemScorer, Outcome},
    engine::{ModelScorer, similarities},
    fetch::{self, MODEL},
    paths::system1_dir,
    protocol::{ItemRef, Kind},
    store::{self, Store},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long the daemon outlives its last connection, so a restarting client finds it alive.
const GRACE: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve scores on the local socket until no client has been connected for a while.
    Serve,
    /// Download the model and verify it, or copy it from DIR (offline) and verify it.
    Fetch {
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
    },
    /// Compute the item vectors a vault lacks and drop the stale ones.
    Backfill {
        #[arg(long, value_name = "PATH")]
        vault: PathBuf,
    },
}

fn main() -> Result<()> {
    match Args::parse().command {
        Command::Serve => serve(),
        Command::Fetch { .. } if fake() => {
            println!("fake mode: no model to fetch");
            Ok(())
        }
        Command::Fetch { from } => {
            let dir = fetch::fetch(&MODEL, &system1_dir()?.join("models"), from.as_deref())?;
            println!("model verified in {}", dir.display());
            Ok(())
        }
        Command::Backfill { vault } => backfill(&vault),
    }
}

/// Tests run the binary without a model.
fn fake() -> bool {
    std::env::var("SKILLVOLUTION_SYSTEM1_FAKE").as_deref() == Ok("1")
}

fn serve() -> Result<()> {
    let grace = match std::env::var("SKILLVOLUTION_SYSTEM1_GRACE_MS") {
        Ok(ms) => Duration::from_millis(ms.parse()?),
        Err(_) => GRACE,
    };
    let home = system1_dir()?;
    // Where item vectors were kept before they moved to the vault. Best effort: a leftover
    // only takes space.
    let _ = std::fs::remove_dir_all(home.join("cache"));
    if fake() {
        return daemon::serve(Box::new(FakeScorer::new(fake_ready_delay()?)), grace);
    }
    let scorer = ModelScorer::start(&MODEL, MODEL.dir(&home.join("models")))?;
    daemon::serve(Box::new(scorer), grace)
}

fn backfill(vault: &Path) -> Result<()> {
    let computed = if fake() {
        FakeScorer::new(Duration::ZERO).backfill(vault)?
    } else {
        let models = system1_dir()?.join("models");
        ModelScorer::load(&MODEL, &MODEL.dir(&models))?.backfill(vault)?
    };
    println!("vectors: {computed} computed");
    Ok(())
}

/// Test-only: how long the fake scorer takes to become ready, as the real model does while
/// it verifies and loads.
fn fake_ready_delay() -> Result<Duration> {
    match std::env::var("SKILLVOLUTION_SYSTEM1_FAKE_READY_MS") {
        Ok(ms) => Ok(Duration::from_millis(ms.parse()?)),
        Err(_) => Ok(Duration::ZERO),
    }
}

/// The name the fake's vectors are stored under.
const FAKE_MODEL: &str = "fake/feature-hashing@1";
const FAKE_DIM: usize = 256;

/// A deterministic scorer for tests, with vectors in the vault as the real one: a text is its
/// bag of words hashed into `FAKE_DIM` buckets, and an item scores its best cosine with the
/// query (no calibration).
struct FakeScorer {
    ready_at: Instant,
}

impl FakeScorer {
    fn new(ready_delay: Duration) -> Self {
        FakeScorer {
            ready_at: Instant::now() + ready_delay,
        }
    }
}

impl ItemScorer for FakeScorer {
    fn ready(&self) -> bool {
        Instant::now() >= self.ready_at
    }

    fn backfill(&self, vault: &Path) -> Result<usize> {
        store::backfill(vault, FAKE_MODEL, |texts| {
            Ok(texts.iter().map(|text| fake_embed(text)).collect())
        })
    }

    fn score(&self, query: &str, vault: &Path, items: &[ItemRef], _kind: Kind) -> Result<Outcome> {
        if !self.ready() {
            bail!("the System 1 model is not loaded");
        }
        let keys: Vec<(String, i64)> = items
            .iter()
            .map(|item| (item.id.clone(), item.version))
            .collect();
        let lookup = Store::vectors(vault, FAKE_MODEL, &keys)?;
        if lookup.missing {
            return Ok(Outcome::NotReady);
        }
        let query = fake_embed(query);
        let mut scores: Vec<(String, f32)> = Vec::new();
        for (id, vectors) in lookup.found {
            let score = vectors
                .iter()
                .map(|vector| query.iter().zip(vector).map(|(x, y)| x * y).sum())
                .fold(f32::NEG_INFINITY, f32::max);
            match scores.iter_mut().find(|(seen, _)| *seen == id) {
                Some((_, best)) => *best = best.max(score),
                None => scores.push((id, score)),
            }
        }
        Ok(Outcome::Scores(scores))
    }

    fn similar(&self, texts: &[String], vault: &Path, items: &[ItemRef]) -> Result<Outcome> {
        if !self.ready() {
            bail!("the System 1 model is not loaded");
        }
        let keys: Vec<(String, i64)> = items
            .iter()
            .map(|item| (item.id.clone(), item.version))
            .collect();
        let lookup = Store::vectors(vault, FAKE_MODEL, &keys)?;
        if lookup.missing {
            return Ok(Outcome::NotReady);
        }
        let candidate: Vec<Vec<f32>> = texts.iter().map(|text| fake_embed(text)).collect();
        Ok(Outcome::Scores(similarities(&candidate, lookup.found)?))
    }
}

/// The lowercase words of `text` counted into buckets by their FNV-1a hash, L2-normalised.
fn fake_embed(text: &str) -> Vec<f32> {
    let mut vector = vec![0.0f32; FAKE_DIM];
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    for word in words {
        let hash = word
            .to_lowercase()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        vector[(hash % FAKE_DIM as u64) as usize] += 1.0;
    }
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        vector.iter_mut().for_each(|x| *x /= norm);
    }
    vector
}
