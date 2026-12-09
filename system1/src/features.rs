//! The features of an item for one request, and the head that turns them into a probability.
//! None of them depends on which item it is: only on how it scores against the others.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// The best cosine over the query's chunks.
    Cos,
    /// `Cos` minus the best `Cos` of the request.
    GapBest,
    /// For the best item, its `Cos` minus the runner-up's; 0 for the others.
    Margin,
    /// The mean cosine over the query's chunks.
    CosMean,
    /// BM25 over the best BM25 of the request.
    Bm25Rel,
}

/// What is measured for one item against one request.
#[derive(Debug, Clone)]
pub struct ItemSignals {
    pub chunk_cos: Vec<f32>,
    pub bm25: f32,
}

/// One row per item, one column per feature of `wanted`, in that order.
pub fn feature_rows(items: &[ItemSignals], wanted: &[Feature]) -> Vec<Vec<f64>> {
    let cos: Vec<f64> = items
        .iter()
        .map(|item| {
            f64::from(
                item.chunk_cos
                    .iter()
                    .copied()
                    .fold(f32::NEG_INFINITY, f32::max),
            )
        })
        .collect();
    let best = cos.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let best_index = cos.iter().position(|&c| c == best);
    let runner_up = cos
        .iter()
        .enumerate()
        .filter(|&(i, _)| Some(i) != best_index)
        .map(|(_, &c)| c)
        .fold(f64::NEG_INFINITY, f64::max);
    let best_bm25 = items
        .iter()
        .map(|item| f64::from(item.bm25))
        .fold(0.0, f64::max);

    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            wanted
                .iter()
                .map(|feature| match feature {
                    Feature::Cos => cos[i],
                    Feature::GapBest => cos[i] - best,
                    Feature::Margin if Some(i) == best_index && runner_up.is_finite() => {
                        cos[i] - runner_up
                    }
                    Feature::Margin => 0.0,
                    Feature::CosMean => {
                        let sum: f32 = item.chunk_cos.iter().sum();
                        f64::from(sum) / item.chunk_cos.len() as f64
                    }
                    Feature::Bm25Rel if best_bm25 > 0.0 => f64::from(item.bm25) / best_bm25,
                    Feature::Bm25Rel => 0.0,
                })
                .collect()
        })
        .collect()
}

/// A logistic regression over `features`: `p = sigmoid(weights · x + bias)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub features: Vec<Feature>,
    pub weights: Vec<f64>,
    pub bias: f64,
}

impl Head {
    /// `row` holds this head's features, in order.
    pub fn p(&self, row: &[f64]) -> f32 {
        let z = self.bias
            + self
                .weights
                .iter()
                .zip(row)
                .map(|(w, x)| w * x)
                .sum::<f64>();
        (1.0 / (1.0 + (-z).exp())) as f32
    }

    /// The probability of each item, in order.
    pub fn scores(&self, items: &[ItemSignals]) -> Vec<f32> {
        feature_rows(items, &self.features)
            .iter()
            .map(|row| self.p(row))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Feature; 5] = [
        Feature::Cos,
        Feature::GapBest,
        Feature::Margin,
        Feature::CosMean,
        Feature::Bm25Rel,
    ];

    fn signals(chunk_cos: &[f32], bm25: f32) -> ItemSignals {
        ItemSignals {
            chunk_cos: chunk_cos.to_vec(),
            bm25,
        }
    }

    fn column(rows: &[Vec<f64>], index: usize) -> Vec<f64> {
        rows.iter().map(|row| row[index]).collect()
    }

    fn assert_close(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-6, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn feature_rows_follow_the_definitions() {
        let items = [
            signals(&[0.2, 0.8], 2.0),
            signals(&[0.5, 0.5], 1.0),
            signals(&[0.1, 0.3], 0.0),
        ];
        let rows = feature_rows(&items, &ALL);
        assert_close(&column(&rows, 0), &[0.8, 0.5, 0.3]);
        assert_close(&column(&rows, 1), &[0.0, -0.3, -0.5]);
        assert_close(&column(&rows, 2), &[0.3, 0.0, 0.0]);
        assert_close(&column(&rows, 3), &[0.5, 0.5, 0.2]);
        assert_close(&column(&rows, 4), &[1.0, 0.5, 0.0]);
    }

    #[test]
    fn one_item_has_zero_gap_and_margin() {
        let rows = feature_rows(&[signals(&[0.7], 1.0)], &ALL);
        assert_close(&column(&rows, 1), &[0.0]);
        assert_close(&column(&rows, 2), &[0.0]);
    }

    #[test]
    fn no_items_give_no_rows() {
        assert!(feature_rows(&[], &ALL).is_empty());
    }

    #[test]
    fn a_tie_for_best_gives_the_first_a_zero_margin() {
        let items = [
            signals(&[0.6], 0.0),
            signals(&[0.6], 0.0),
            signals(&[0.1], 0.0),
        ];
        let rows = feature_rows(&items, &[Feature::Margin]);
        assert_close(&column(&rows, 0), &[0.0, 0.0, 0.0]);
    }

    #[test]
    fn zero_bm25_everywhere_gives_zero_bm25_rel() {
        let items = [signals(&[0.6], 0.0), signals(&[0.1], 0.0)];
        let rows = feature_rows(&items, &[Feature::Bm25Rel]);
        assert_close(&column(&rows, 0), &[0.0, 0.0]);
    }
}
