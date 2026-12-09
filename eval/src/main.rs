use anyhow::{Result, bail};
use clap::Parser;
use skillvolution_eval::{
    baseline, items, split,
    system1_eval::{self, Granite, GraniteGte, Similarity},
};
use skillvolution_system1::{calibration::Calibration, fetch::MODEL, paths::system1_dir};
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
    /// Fits the System 1 calibration or scores System 1 against the gold sets.
    System1 {
        #[arg(long, value_parser = ["test", "calibration"])]
        set: String,
        /// Fits a and b on the calibration set instead of reporting.
        #[arg(long)]
        fit: bool,
        /// `a` is the daemon's granite scoring; `b` adds the gte reranker over the top 15
        /// and is report-only: it never writes `calibration.json`.
        #[arg(long, value_parser = ["a", "b"], default_value = "a")]
        config: String,
        #[arg(long, default_value = "eval-data")]
        data_dir: PathBuf,
        /// A verified granite directory; default `~/.skillvolution/system1/models/<pin>`.
        #[arg(long)]
        model_dir: Option<PathBuf>,
        /// The gte reranker's Hugging Face snapshot directory (config b only).
        #[arg(long)]
        reranker_dir: Option<PathBuf>,
        /// Where `--fit` writes the parameters (config a only).
        #[arg(long, default_value = "system1/calibration.json")]
        calibration_out: PathBuf,
        /// Report what each of these thresholds would give instead (comma-separated).
        #[arg(long, value_delimiter = ',')]
        sweep: Vec<f64>,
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
        Cli::System1 {
            set,
            fit,
            config,
            data_dir,
            model_dir,
            reranker_dir,
            calibration_out,
            sweep,
        } => {
            if fit && set != "calibration" {
                bail!("--fit needs --set calibration");
            }
            let model_dir = match model_dir {
                Some(dir) => dir,
                None => MODEL.dir(&system1_dir()?.join("models")),
            };
            let sim: Box<dyn Similarity> = match (config.as_str(), reranker_dir) {
                ("b", Some(reranker_dir)) => Box::new(GraniteGte::load(&model_dir, &reranker_dir)?),
                ("b", None) => bail!("--config b needs --reranker-dir"),
                _ => Box::new(Granite::load(&model_dir)?),
            };
            if fit {
                let calibration = system1_eval::fit(&data_dir, sim.as_ref())?;
                println!(
                    "a = {}, b = {}",
                    calibration.skills.weights[0], calibration.skills.bias
                );
                if config == "a" {
                    system1_eval::write_calibration(&calibration_out, &calibration)?;
                    println!("written to {}", calibration_out.display());
                }
            } else {
                let calibration = if config == "a" {
                    Calibration::embedded()?
                } else {
                    system1_eval::fit(&data_dir, sim.as_ref())?
                };
                let report = if sweep.is_empty() {
                    system1_eval::evaluate(&data_dir, &set, sim.as_ref(), &calibration)?
                } else {
                    system1_eval::sweep(&data_dir, &set, sim.as_ref(), &calibration, &sweep)?
                };
                print!("{report}");
            }
        }
    }
    Ok(())
}
