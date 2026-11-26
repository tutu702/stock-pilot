//! Condition tree evaluation.
//!
//! The evaluator walks a strategy's entry/exit tree and reports whether it
//! matched plus the human-readable reasons behind that verdict.

use super::factors::FactorSource;
use super::types::{CrossDirection, StrategyCondition};

/// Outcome of evaluating one condition tree.
#[derive(Debug, Clone, Default)]
pub struct EvalOutcome {
    pub matched: bool,
    /// Why the tree matched — one entry per satisfied leaf.
    pub reasons: Vec<String>,
    /// Problems that prevented a verdict (unknown factor, missing data).
    pub warnings: Vec<String>,
}

/// Evaluate a condition tree against a factor source.
pub fn evaluate(cond: &StrategyCondition, src: &dyn FactorSource) -> EvalOutcome {
    match cond {
        StrategyCondition::And { children } => {
            let mut all = true;
            let mut reasons = Vec::new();
            let mut warnings = Vec::new();
            for child in children {
                let r = evaluate(child, src);
                if !r.matched {
                    all = false;
                }
                reasons.extend(r.reasons);
                warnings.extend(r.warnings);
            }
            EvalOutcome {
                matched: all,
                reasons,
                warnings,
            }
        }
        StrategyCondition::Or { children } => {
            let mut any = false;
            let mut reasons = Vec::new();
            let mut warnings = Vec::new();
            for child in children {
                let r = evaluate(child, src);
                if r.matched {
                    any = true;
                    reasons.extend(r.reasons);
                } else {
                    warnings.extend(r.warnings);
                }
            }
            EvalOutcome {
                matched: any,
                reasons,
                warnings,
            }
        }
        StrategyCondition::Leaf(leaf) => eval_leaf(leaf, src),
        StrategyCondition::Cross(cross) => eval_cross(cross, src),
    }
}

fn eval_leaf(leaf: &super::types::ConditionLeaf, src: &dyn FactorSource) -> EvalOutcome {
    let Some(lhs) = src.factor(&leaf.factor, &leaf.params) else {
        return EvalOutcome {
            matched: false,
            reasons: Vec::new(),
            warnings: vec![format!("因子 {} 无可用数据", leaf.factor)],
        };
    };
    let rhs = if let Some(constant) = leaf.value.as_ref().and_then(|v| v.as_f64()) {
        constant
    } else if let Some(other) = &leaf.value_factor {
        match src.factor(other, &super::types::Params::new()) {
            Some(v) => v,
            None => {
                return EvalOutcome {
                    matched: false,
                    reasons: Vec::new(),
                    warnings: vec![format!("对照因子 {} 无可用数据", other)],
                }
            }
        }
    } else {
        return EvalOutcome {
            matched: false,
            reasons: Vec::new(),
            warnings: vec![format!("条件 {} 缺少比较值", leaf.factor)],
        };
    };
    let matched = leaf.op.apply(lhs, rhs);
    EvalOutcome {
        matched,
        reasons: if matched {
            vec![format!(
                "{}({:.4}) {} {:.4}",
                leaf.factor,
                lhs,
                leaf.op.symbol(),
                rhs
            )]
        } else {
            Vec::new()
        },
        warnings: Vec::new(),
    }
}

fn eval_cross(cross: &super::types::ConditionCross, src: &dyn FactorSource) -> EvalOutcome {
    let empty = super::types::Params::new();
    let (Some(cur_a), Some(prev_a), Some(cur_b), Some(prev_b)) = (
        src.factor(&cross.factor, &cross.params),
        src.factor_prev(&cross.factor, &cross.params),
        src.factor(&cross.other, &empty),
        src.factor_prev(&cross.other, &empty),
    ) else {
        return EvalOutcome {
            matched: false,
            reasons: Vec::new(),
            warnings: vec![format!(
                "穿越条件 {} / {} 数据不足",
                cross.factor, cross.other
            )],
        };
    };
    let crossed = match cross.direction {
        CrossDirection::Above => prev_a <= prev_b && cur_a > cur_b,
        CrossDirection::Below => prev_a >= prev_b && cur_a < cur_b,
    };
    EvalOutcome {
        matched: crossed,
        reasons: if crossed {
            vec![format!(
                "{} {} {} ({:.4} → {:.4})",
                cross.factor,
                match cross.direction {
                    CrossDirection::Above => "上穿",
                    CrossDirection::Below => "下穿",
                },
                cross.other,
                prev_a,
                cur_a
            )]
        } else {
            Vec::new()
        },
        warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::types::{Comparator, ConditionLeaf, Params};
    use serde_json::json;
    use std::collections::BTreeMap;

    struct MapSource {
        values: BTreeMap<String, f64>,
        previous: BTreeMap<String, f64>,
    }

    impl FactorSource for MapSource {
        fn factor(&self, id: &str, _p: &Params) -> Option<f64> {
            self.values.get(id).copied()
        }
        fn factor_prev(&self, id: &str, _p: &Params) -> Option<f64> {
            self.previous.get(id).copied()
        }
    }

    fn leaf(factor: &str, op: Comparator, value: f64) -> StrategyCondition {
        StrategyCondition::Leaf(ConditionLeaf {
            factor: factor.to_string(),
            op,
            value: Some(serde_json::json!(value)),
            value_factor: None,
            params: Params::new(),
        })
    }

    #[test]
    fn and_tree_requires_every_leaf() {
        let src = MapSource {
            values: BTreeMap::from([("rsi14".to_string(), 25.0)]),
            previous: BTreeMap::new(),
        };
        let tree = StrategyCondition::And {
            children: vec![
                leaf("rsi14", Comparator::Lt, 30.0),
                leaf("rsi14", Comparator::Gt, 40.0),
            ],
        };
        let out = evaluate(&tree, &src);
        assert!(!out.matched);
    }

    #[test]
    fn satisfied_leaf_produces_a_reason() {
        let src = MapSource {
            values: BTreeMap::from([("rsi14".to_string(), 25.0)]),
            previous: BTreeMap::new(),
        };
        let tree = leaf("rsi14", Comparator::Lt, 30.0);
        let out = evaluate(&tree, &src);
        assert!(out.matched);
        assert_eq!(out.reasons.len(), 1);
        assert!(out.reasons[0].contains("rsi14"));
    }

    #[test]
    fn missing_factor_is_a_warning_not_a_match() {
        let src = MapSource {
            values: BTreeMap::new(),
            previous: BTreeMap::new(),
        };
        let out = evaluate(&leaf("rsi14", Comparator::Lt, 30.0), &src);
        assert!(!out.matched);
        assert_eq!(out.warnings.len(), 1);
    }

    #[test]
    fn leaf_can_compare_two_factors() {
        let src = MapSource {
            values: BTreeMap::from([
                ("ma_bias20".to_string(), 0.03),
                ("vol_ratio5_20".to_string(), 1.2),
            ]),
            previous: BTreeMap::new(),
        };
        let tree = StrategyCondition::Leaf(ConditionLeaf {
            factor: "vol_ratio5_20".to_string(),
            op: Comparator::Gt,
            value: None,
            value_factor: Some("ma_bias20".to_string()),
            params: Params::new(),
        });
        assert!(evaluate(&tree, &src).matched);
    }

    #[test]
    fn cross_detects_a_move_above() {
        let src = MapSource {
            values: BTreeMap::from([
                ("macd_diff".to_string(), 0.5),
                ("macd_dea".to_string(), 0.2),
            ]),
            previous: BTreeMap::from([
                ("macd_diff".to_string(), 0.1),
                ("macd_dea".to_string(), 0.3),
            ]),
        };
        let tree: StrategyCondition = serde_json::from_value(json!({
            "kind": "cross",
            "factor": "macd_diff",
            "other": "macd_dea",
            "direction": "above"
        }))
        .expect("tree parses");
        assert!(evaluate(&tree, &src).matched);
    }

    #[test]
    fn or_tree_matches_when_one_branch_hits() {
        let src = MapSource {
            values: BTreeMap::from([("rsi14".to_string(), 25.0)]),
            previous: BTreeMap::new(),
        };
        let tree = StrategyCondition::Or {
            children: vec![
                leaf("rsi14", Comparator::Lt, 30.0),
                leaf("rsi14", Comparator::Gt, 40.0),
            ],
        };
        assert!(evaluate(&tree, &src).matched);
    }
}
