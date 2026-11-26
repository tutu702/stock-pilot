//! Scoring — turn factor values into a comparable 0..100 score.
//!
//! Each scoring factor is min-max normalized across the candidate set,
//! optionally inverted for `low` direction, then combined with its weight.

use std::collections::BTreeMap;

use super::types::ScoreDirection;

/// Normalized values of one factor across all candidates.
///
/// `None` marks a candidate that has no value for the factor (warm-up or
/// missing data) — it contributes nothing to the score.
pub fn normalize(values: &[Option<f64>], direction: ScoreDirection) -> Vec<Option<f64>> {
    let present: Vec<f64> = values.iter().filter_map(|v| *v).collect();
    if present.is_empty() {
        return vec![None; values.len()];
    }
    let min = present.iter().copied().fold(f64::INFINITY, f64::min);
    let max = present.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    values
        .iter()
        .map(|v| {
            let v = (*v)?;
            let raw = if span.abs() < f64::EPSILON {
                // A factor that is identical for every candidate carries no
                // information — score it as neutral.
                0.5
            } else {
                (v - min) / span
            };
            Some(match direction {
                ScoreDirection::High => raw,
                ScoreDirection::Low => 1.0 - raw,
            })
        })
        .collect()
}

/// The scores of every candidate plus the weights that were actually used.
pub struct ScoreOutcome {
    pub scores: Vec<f64>,
    /// Effective (normalized) weights of the factors that had data.
    pub weights: BTreeMap<String, f64>,
}

/// Score a candidate set.
///
/// `values[i]` holds the factor values of candidate `i`. Factors without
/// any data across the whole set are skipped instead of contributing
/// zeroes to every score.
pub fn apply(
    values: &[BTreeMap<String, Option<f64>>],
    scoring: &BTreeMap<String, f64>,
    directions: &BTreeMap<String, ScoreDirection>,
) -> ScoreOutcome {
    let mut normalized: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    for (factor, weight) in scoring {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let raw: Vec<Option<f64>> = values
            .iter()
            .map(|v| v.get(factor).copied().flatten())
            .collect();
        if raw.iter().all(|v| v.is_none()) {
            continue;
        }
        let direction = directions
            .get(factor)
            .copied()
            .unwrap_or(ScoreDirection::High);
        normalized.insert(factor.clone(), normalize(&raw, direction));
    }

    let included: Vec<(String, f64)> = scoring
        .iter()
        .filter(|(factor, w)| w.is_finite() && **w > 0.0 && normalized.contains_key(*factor))
        .map(|(factor, w)| (factor.clone(), *w))
        .collect();

    let weight_sum: f64 = included.iter().map(|(_, w)| *w).sum();

    let scores = if weight_sum <= 0.0 {
        vec![0.0; values.len()]
    } else {
        values
            .iter()
            .enumerate()
            .map(|(i, _)| {
                let mut sum = 0.0;
                for (factor, weight) in &included {
                    let contribution = normalized
                        .get(factor)
                        .and_then(|series| series.get(i).copied().flatten())
                        .unwrap_or(0.0);
                    sum += weight * contribution;
                }
                sum / weight_sum * 100.0
            })
            .collect()
    };

    let weights = included
        .into_iter()
        .map(|(factor, w)| (factor, w / weight_sum))
        .collect();

    ScoreOutcome { scores, weights }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, f64)]) -> BTreeMap<String, Option<f64>> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Some(*v)))
            .collect()
    }

    #[test]
    fn normalization_spans_the_candidate_range() {
        let values = vec![Some(1.0), Some(3.0), Some(5.0)];
        let n = normalize(&values, ScoreDirection::High);
        assert_eq!(n, vec![Some(0.0), Some(0.5), Some(1.0)]);
    }

    #[test]
    fn low_direction_inverts_the_normalized_value() {
        let values = vec![Some(1.0), Some(3.0), Some(5.0)];
        let n = normalize(&values, ScoreDirection::Low);
        assert_eq!(n, vec![Some(1.0), Some(0.5), Some(0.0)]);
    }

    #[test]
    fn identical_values_normalize_to_the_neutral_midpoint() {
        let values = vec![Some(7.0), Some(7.0)];
        let n = normalize(&values, ScoreDirection::High);
        assert_eq!(n, vec![Some(0.5), Some(0.5)]);
    }

    #[test]
    fn missing_values_stay_missing() {
        let values = vec![Some(1.0), None];
        let n = normalize(&values, ScoreDirection::High);
        assert_eq!(n[1], None);
    }

    #[test]
    fn weighted_scores_land_between_zero_and_hundred() {
        let values = vec![row(&[("a", 1.0)]), row(&[("a", 3.0)])];
        let scoring = BTreeMap::from([("a".to_string(), 1.0)]);
        let out = apply(&values, &scoring, &BTreeMap::new());
        assert!((out.scores[0] - 0.0).abs() < 1e-9);
        assert!((out.scores[1] - 100.0).abs() < 1e-9);
    }

    #[test]
    fn factors_without_data_are_skipped() {
        let values = vec![row(&[("a", 1.0)]), row(&[("a", 2.0)])];
        let scoring = BTreeMap::from([("a".to_string(), 1.0), ("missing".to_string(), 5.0)]);
        let out = apply(&values, &scoring, &BTreeMap::new());
        assert_eq!(out.weights.len(), 1);
        assert!(out.weights.contains_key("a"));
    }

    #[test]
    fn candidates_without_a_factor_contribute_zero_for_it() {
        let mut third = BTreeMap::new();
        third.insert("a".to_string(), None);
        let values = vec![row(&[("a", 1.0)]), row(&[("a", 3.0)]), third];
        let scoring = BTreeMap::from([("a".to_string(), 1.0)]);
        let out = apply(&values, &scoring, &BTreeMap::new());
        assert!((out.scores[0] - 0.0).abs() < 1e-9);
        assert!((out.scores[1] - 100.0).abs() < 1e-9);
        assert!((out.scores[2] - 0.0).abs() < 1e-9);
    }
}
