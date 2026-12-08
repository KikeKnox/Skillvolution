use crate::items::{Item, load_items};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{collections::BTreeSet, fs, path::Path};

pub const SEED: u64 = 20261208;
/// Share of the non-built-in items held out as unseen, in percent.
const UNSEEN_PERCENT: usize = 30;
/// Two items are related when they share at least this many tags: with one, everything
/// ends up in a single cluster.
const MIN_SHARED_TAGS: usize = 2;

#[derive(Serialize)]
pub struct Split {
    pub seed: u64,
    pub unseen: Vec<String>,
    pub clusters: Vec<Vec<String>>,
}

pub fn split_file(items: &Path, out: &Path) -> Result<Split> {
    let result = split(&load_items(items)?);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, serde_json::to_string_pretty(&result)?)
        .with_context(|| format!("write {}", out.display()))?;
    Ok(result)
}

/// Holds out whole clusters, in seeded random order, until about 30 % of the items are
/// unseen. Built-ins are never clustered, so they always stay seen.
pub fn split(items: &[Item]) -> Split {
    let skills: Vec<&Item> = items.iter().filter(|item| !item.builtin).collect();
    let mut clusters = clusters(&skills);
    shuffle(&mut clusters, SEED);

    let target = (skills.len() * UNSEEN_PERCENT).div_ceil(100);
    let mut unseen = Vec::new();
    for cluster in &clusters {
        if unseen.len() >= target {
            break;
        }
        unseen.extend(cluster.iter().cloned());
    }
    unseen.sort();
    Split {
        seed: SEED,
        unseen,
        clusters,
    }
}

/// Connected components of the "share at least `MIN_SHARED_TAGS` tags" graph. Ids are
/// sorted inside each cluster and clusters by first id, so the result does not depend on
/// the input order.
fn clusters(items: &[&Item]) -> Vec<Vec<String>> {
    let mut group: Vec<usize> = (0..items.len()).collect();
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            if shared_tags(items[i], items[j]) >= MIN_SHARED_TAGS {
                let (keep, replace) = (group[i], group[j]);
                group
                    .iter_mut()
                    .filter(|g| **g == replace)
                    .for_each(|g| *g = keep);
            }
        }
    }
    let labels: BTreeSet<usize> = group.iter().copied().collect();
    let mut clusters: Vec<Vec<String>> = labels
        .into_iter()
        .map(|label| {
            let mut ids: Vec<String> = (0..items.len())
                .filter(|&i| group[i] == label)
                .map(|i| items[i].id.clone())
                .collect();
            ids.sort();
            ids
        })
        .collect();
    clusters.sort();
    clusters
}

fn shared_tags(a: &Item, b: &Item) -> usize {
    a.tags.iter().filter(|tag| b.tags.contains(tag)).count()
}

/// Fisher-Yates driven by splitmix64, so the order needs no external crate.
fn shuffle<T>(values: &mut [T], seed: u64) {
    let mut state = seed;
    for i in (1..values.len()).rev() {
        values.swap(i, (splitmix64(&mut state) % (i as u64 + 1)) as usize);
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
