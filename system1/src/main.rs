//! `skillvolution-system1`: the local daemon that scores vault items for a task description.

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use skillvolution_system1::{
    cache::{ITEM_TEXT_VERSION, VectorCache},
    daemon::{self, ItemScorer},
    engine::ModelScorer,
    fetch::{self, MODEL},
    paths::system1_dir,
    protocol::{ItemRef, ItemText, Kind},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Mutex,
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
    if fake() {
        return daemon::serve(Box::new(FakeScorer::new(fake_ready_delay()?)), grace);
    }
    let home = system1_dir()?;
    let cache = VectorCache::open(&home.join("cache"), &MODEL.id(), ITEM_TEXT_VERSION)?;
    let scorer = ModelScorer::start(&MODEL, MODEL.dir(&home.join("models")), cache)?;
    daemon::serve(Box::new(scorer), grace)
}

/// Test-only: how long the fake scorer takes to become ready, as the real model does while
/// it verifies and loads.
fn fake_ready_delay() -> Result<Duration> {
    match std::env::var("SKILLVOLUTION_SYSTEM1_FAKE_READY_MS") {
        Ok(ms) => Ok(Duration::from_millis(ms.parse()?)),
        Err(_) => Ok(Duration::ZERO),
    }
}

/// A deterministic scorer for tests: the fraction of the query's words found in the item's text.
struct FakeScorer {
    texts: Mutex<HashMap<String, String>>,
    ready_at: Instant,
}

impl FakeScorer {
    fn new(ready_delay: Duration) -> Self {
        FakeScorer {
            texts: Mutex::default(),
            ready_at: Instant::now() + ready_delay,
        }
    }
}

impl ItemScorer for FakeScorer {
    fn ready(&self) -> bool {
        Instant::now() >= self.ready_at
    }

    fn missing(&self, items: &[ItemRef]) -> Vec<String> {
        let texts = self.texts.lock().unwrap();
        items
            .iter()
            .filter(|item| !texts.contains_key(&item.hash))
            .map(|item| item.hash.clone())
            .collect()
    }

    fn add_texts(&self, texts: Vec<ItemText>) {
        let mut known = self.texts.lock().unwrap();
        known.extend(texts.into_iter().map(|text| (text.hash, text.text)));
    }

    fn score(&self, query: &str, items: &[ItemRef], _kind: Kind) -> Result<Vec<(String, f32)>> {
        if !self.ready() {
            bail!("the System 1 model is not loaded");
        }
        let texts = self.texts.lock().unwrap();
        let query = words(query);
        let mut scores: Vec<(String, f32)> = Vec::new();
        for item in items {
            let Some(text) = texts.get(&item.hash) else {
                bail!("no text for {}", item.id);
            };
            let text = words(text);
            let found = query.iter().filter(|word| text.contains(word)).count();
            let score = found as f32 / query.len().max(1) as f32;
            match scores.iter_mut().find(|(id, _)| *id == item.id) {
                Some((_, best)) => *best = best.max(score),
                None => scores.push((item.id.clone(), score)),
            }
        }
        Ok(scores)
    }
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}
