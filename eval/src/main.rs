use anyhow::{Result, bail};
use clap::Parser;
use skillvolution_eval::{
    baseline, cv, duplicates, items, split,
    system1_eval::{self, Granite, GraniteGte, Similarity},
    variants::TextVariant,
};
use skillvolution_system1::{
    calibration::Calibration, engine::ModelScorer, features::Feature, fetch::MODEL,
    paths::system1_dir, protocol::THRESHOLD,
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "System 1 evaluation tool")]
enum Cli {
    /// Copies the vault's global items to a JSON file.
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
        /// Fits the heads on the calibration set instead of reporting (config a only).
        #[arg(long)]
        fit: bool,
        /// The item texts `--fit` scores.
        #[arg(long, value_enum, default_value = "t2")]
        variant: TextVariant,
        /// The features of the skills head `--fit` fits (comma-separated, `cos` first); the
        /// agents head is always `cos`.
        #[arg(long, value_parser = parse_feature, value_delimiter = ',', default_value = "cos,gap_best")]
        features: Vec<Feature>,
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
    /// Cross-validates System 1 configurations on the calibration set, one cluster out.
    Cv {
        /// Runs the pre-registered selection of item text and head features.
        #[arg(long)]
        select: bool,
        #[arg(long, default_value = "eval-data")]
        data_dir: PathBuf,
        /// A verified granite directory; default `~/.skillvolution/system1/models/<pin>`.
        #[arg(long)]
        model_dir: Option<PathBuf>,
    },
    /// Measures how well the vectors find the skill a rewritten lesson repeats.
    Duplicates {
        #[arg(long, default_value = "eval-data")]
        data_dir: PathBuf,
        /// A verified granite directory; default `~/.skillvolution/system1/models/<pin>`.
        #[arg(long)]
        model_dir: Option<PathBuf>,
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
            variant,
            features,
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
            if fit && config != "a" {
                bail!("--fit needs --config a: config b never writes calibration.json");
            }
            let model_dir = model_dir_or_default(model_dir)?;
            if fit {
                let granite = Granite::load(&model_dir)?;
                let (calibration, skipped) =
                    system1_eval::fit(&data_dir, variant, &features, |q, t| {
                        granite.chunk_similarities(q, t)
                    })?;
                println!("skipped {skipped} queries whose gold has an unseen item");
                println!("skills: {}", system1_eval::describe(&calibration.skills));
                println!("agents: {}", system1_eval::describe(&calibration.agents));
                system1_eval::write_calibration(&calibration_out, &calibration)?;
                println!("written to {}", calibration_out.display());
                println!(
                    "THRESHOLD is protocol::THRESHOLD = {THRESHOLD:.3}; update it if the CV chose another"
                );
            } else {
                let sim: Box<dyn Similarity> = match (config.as_str(), reranker_dir) {
                    ("b", Some(reranker_dir)) => {
                        Box::new(GraniteGte::load(&model_dir, &reranker_dir)?)
                    }
                    ("b", None) => bail!("--config b needs --reranker-dir"),
                    _ => Box::new(Granite::load(&model_dir)?),
                };
                let calibration = if config == "a" {
                    Calibration::embedded()?
                } else {
                    system1_eval::fit_similarity(&data_dir, sim.as_ref())?
                };
                let report = if sweep.is_empty() {
                    system1_eval::evaluate(&data_dir, &set, sim.as_ref(), &calibration)?
                } else {
                    system1_eval::sweep(&data_dir, &set, sim.as_ref(), &calibration, &sweep)?
                };
                print!("{report}");
            }
        }
        Cli::Cv {
            select,
            data_dir,
            model_dir,
        } => {
            if !select {
                bail!("`cv` only runs the pre-registered selection: pass --select");
            }
            let granite = Granite::load(&model_dir_or_default(model_dir)?)?;
            print!("{}", cv::select_report(&data_dir, &granite)?);
        }
        Cli::Duplicates {
            data_dir,
            model_dir,
        } => {
            let scorer = ModelScorer::load(&MODEL, &model_dir_or_default(model_dir)?)?;
            print!("{}", duplicates::run(&data_dir, &scorer)?);
        }
    }
    Ok(())
}

fn parse_feature(name: &str) -> Result<Feature, String> {
    serde_json::from_value(name.into()).map_err(|_| format!("unknown feature `{name}`"))
}

fn model_dir_or_default(model_dir: Option<PathBuf>) -> Result<PathBuf> {
    match model_dir {
        Some(dir) => Ok(dir),
        None => Ok(MODEL.dir(&system1_dir()?.join("models"))),
    }
}
