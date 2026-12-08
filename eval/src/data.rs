//! Readers for the evaluation files in `eval-data/`.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// One line of `test.v1.jsonl` / `calibration.v1.jsonl`; the other fields are not needed.
#[derive(Debug, Deserialize)]
pub struct Query {
    pub qid: String,
    pub query: String,
    pub lang: String,
}

/// `gold: None` marks a disputed query, which the metrics leave out; `Some(vec![])` is a
/// negative by label.
#[derive(Debug, Deserialize)]
pub struct GoldEntry {
    pub gold: Option<Vec<String>>,
    pub disputed: Vec<String>,
}

pub type Gold = BTreeMap<String, GoldEntry>;

pub fn load_queries(path: &Path) -> Result<Vec<Query>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).with_context(|| format!("parse {}", path.display())))
        .collect()
}

pub fn load_gold(path: &Path) -> Result<Gold> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

pub fn load_unseen(path: &Path) -> Result<BTreeSet<String>> {
    #[derive(Deserialize)]
    struct SplitFile {
        unseen: BTreeSet<String>,
    }
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let file: SplitFile =
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    Ok(file.unseen)
}
