//! Turns a cosine similarity into a probability that the item is useful. The parameters are
//! fitted offline and live in `calibration.json`; until then they are the identity sigmoid.

use anyhow::Result;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Calibration {
    pub a: f64,
    pub b: f64,
}

impl Calibration {
    pub fn embedded() -> Result<Self> {
        Ok(serde_json::from_str(include_str!("../calibration.json"))?)
    }

    /// `sigmoid(a * similarity + b)`.
    pub fn p(&self, similarity: f32) -> f32 {
        let z = self.a * f64::from(similarity) + self.b;
        (1.0 / (1.0 + (-z).exp())) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_parameters_parse_and_rise_with_similarity() {
        let calibration = Calibration::embedded().unwrap();
        let (low, high) = (calibration.p(0.1), calibration.p(0.95));
        assert!((0.0..=1.0).contains(&low) && (0.0..=1.0).contains(&high));
        assert!(high > low);
    }

    #[test]
    fn a_sigmoid_with_no_bias_maps_zero_to_one_half() {
        let calibration = Calibration { a: 1.0, b: 0.0 };
        assert!((calibration.p(0.0) - 0.5).abs() < 1e-6);
    }
}
