//! Turns an item's features into a probability that it is useful. The heads are fitted
//! offline and live in `calibration.json`, one per kind of item.

use crate::{features::Head, protocol::Kind};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Calibration {
    pub version: u32,
    pub fitted: bool,
    pub skills: Head,
    pub agents: Head,
}

impl Calibration {
    pub fn embedded() -> Result<Self> {
        let calibration: Self = serde_json::from_str(include_str!("../calibration.json"))?;
        if calibration.version != VERSION {
            bail!(
                "calibration.json is version {}, expected {VERSION}",
                calibration.version
            );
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
    use crate::features::Feature;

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

    #[test]
    fn the_embedded_v2_parses_and_rises_with_similarity() {
        let calibration = Calibration::embedded().unwrap();
        for kind in [Kind::Skill, Kind::Agent] {
            let head = calibration.head(kind);
            let (low, high) = (head.p(&[0.1]), head.p(&[0.95]));
            assert!((0.0..=1.0).contains(&low) && (0.0..=1.0).contains(&high));
            assert!(high > low);
        }
    }
}
