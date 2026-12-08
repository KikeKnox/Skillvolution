use anyhow::Result;
use clap::Parser;
use skillvolution_eval::{baseline, items, split};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "System 1 evaluation tool")]
enum Cli {
    /// Copies the vault's global items (plus the built-in agents) to a JSON file.
    Snapshot {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Splits a snapshot into seen and unseen items by whole topic clusters.
    Split {
        #[arg(long)]
        items: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Measures the lexical baselines on the test or calibration set.
    Baseline {
        #[arg(long, value_parser = ["test", "calibration"])]
        set: String,
        #[arg(long, default_value = "eval-data")]
        data_dir: PathBuf,
    },
}

fn main() -> Result<()> {
    match Cli::parse() {
        Cli::Snapshot { db, out } => {
            let count = items::snapshot(&db, &out)?;
            println!("{count} items -> {}", out.display());
        }
        Cli::Split { items, out } => {
            let result = split::split_file(&items, &out)?;
            println!(
                "{} unseen, {} clusters -> {}",
                result.unseen.len(),
                result.clusters.len(),
                out.display()
            );
        }
        Cli::Baseline { set, data_dir } => {
            let result = baseline::run(&data_dir, &set)?;
            print!("{}", result.to_markdown());
        }
    }
    Ok(())
}
