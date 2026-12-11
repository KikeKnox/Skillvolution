//! Internal evaluation tool for System 1: snapshots the vault's global items and splits
//! them into seen and unseen sets, then scores systems against the agreed gold. Its
//! output is vault data and is never committed.

pub mod baseline;
pub mod cv;
pub mod data;
pub mod duplicates;
pub mod items;
pub mod metrics;
pub mod split;
pub mod system1_eval;
pub mod variants;
