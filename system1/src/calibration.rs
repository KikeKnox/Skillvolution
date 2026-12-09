//! Turns an item's features into a probability that it is useful. The heads are fitted
//! offline and live in `calibration.json`, one per kind of item.

use crate::{
    features::{Feature, Head},
    protocol::Kind,
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// The format of `calibration.json` this build reads.
pub const VERSION: u32 = 2;

/// Why no served head may use `Feature::Bm25Rel`: the engine scores with `bm25: 0.0`, so a
/// head trained on real BM25 would be fed a value it never saw.
pub const BM25_NOT_SENT: &str = "BM25 is not sent to the daemon yet";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Calibration {
    pub version: u32,
    pub fitted: bool,
    pub skills: Head,
    pub agents: Head,
}

impl Calibration {
    pub fn embedded() -> Result<Self> {
        Self::parse(include_str!("../calibration.json"))
    }

    fn parse(json: &str) -> Result<Self> {
        let calibration: Self = serde_json::from_str(json)?;
        if calibration.version != VERSION {
            bail!(
                "calibration.json is version {}, expected {VERSION}",
                calibration.version
            );
        }
        for (name, head) in [
            ("skills", &calibration.skills),
            ("agents", &calibration.agents),
        ] {
            if head.weights.len() != head.features.len() {
                bail!(
                    "calibration.json: the {name} head has {} weights for {} features",
                    head.weights.len(),
                    head.features.len()
                );
            }
            if head.features.contains(&Feature::Bm25Rel) {
                bail!("calibration.json: the {name} head uses bm25_rel, but {BM25_NOT_SENT}");
            }
        }
        Ok(calibration)
    }

    pub fn head(&self, kind: Kind) -> &Head {
        match kind {
            Kind::Skill => &self.skills,
            Kind::Agent => &self.agents,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{Feature, ItemSignals};

    #[test]
    fn a_cos_only_head_matches_the_v1_formula() {
        let head = Head {
            features: vec![Feature::Cos],
            weights: vec![72.509],
            bias: -62.413,
        };
        let expected = 1.0 / (1.0 + (-(72.509_f64 * 0.873 - 62.413)).exp());
        assert!((f64::from(head.p(&[0.873])) - expected).abs() < 1e-6);
    }

    fn json(version: u32, weights: &str) -> String {
        format!(
            r#"{{"version":{version},"fitted":true,
                "skills":{{"features":["cos"],"weights":{weights},"bias":-1.0}},
                "agents":{{"features":["cos"],"weights":[1.0],"bias":-1.0}}}}"#
        )
    }

    #[test]
    fn only_the_current_version_is_accepted() {
        assert!(Calibration::parse(&json(VERSION, "[1.0]")).is_ok());
        assert!(Calibration::parse(&json(1, "[1.0]")).is_err());
        assert!(Calibration::parse(&json(VERSION + 1, "[1.0]")).is_err());
    }

    #[test]
    fn a_head_needs_one_weight_per_feature() {
        assert!(Calibration::parse(&json(VERSION, "[]")).is_err());
        assert!(Calibration::parse(&json(VERSION, "[1.0, 2.0]")).is_err());
    }

    #[test]
    fn a_head_using_bm25_is_refused() {
        let with_bm25 = json(VERSION, "[1.0]").replace(
            r#""features":["cos"],"weights":[1.0],"bias":-1.0}}"#,
            r#""features":["bm25_rel"],"weights":[1.0],"bias":-1.0}}"#,
        );
        let error = Calibration::parse(&with_bm25).unwrap_err().to_string();
        assert!(error.contains(BM25_NOT_SENT), "{error}");
    }

    #[test]
    fn the_embedded_v2_parses_and_rises_with_similarity() {
        let calibration = Calibration::embedded().unwrap();
        for kind in [Kind::Skill, Kind::Agent] {
            let pool = [0.1, 0.95].map(|cos| ItemSignals {
                chunk_cos: vec![cos],
                bm25: 0.0,
            });
            let p = calibration.head(kind).scores(&pool);
            assert!(p.iter().all(|p| (0.0..=1.0).contains(p)));
            assert!(p[1] > p[0]);
        }
    }
}
