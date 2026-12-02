//! Per-user strategy overrides.
//!
//! Every user keeps their own adjustments of a strategy's parameters,
//! baseline filter and scoring table. The overrides are stored as JSON so
//! new fields can be added without a schema change.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

use super::types::{BasicFilter, Params, ScoreDirection};

/// The user-adjustable part of a strategy.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverridePayload {
    #[serde(default)]
    pub params: Option<Params>,
    #[serde(default)]
    pub basic_filter: Option<BasicFilter>,
    #[serde(default)]
    pub scoring: Option<BTreeMap<String, f64>>,
    /// When set, the stored scoring table replaces the strategy's own
    /// table instead of being merged into it.
    #[serde(default)]
    pub scoring_replace: Option<bool>,
    #[serde(default)]
    pub scoring_directions: Option<BTreeMap<String, ScoreDirection>>,
    #[serde(default)]
    pub stop_loss: Option<f64>,
    #[serde(default)]
    pub max_hold_days: Option<i64>,
    #[serde(default)]
    pub display_limit: Option<usize>,
}

impl OverridePayload {
    /// Overlay `other` on top of `self` — every field present in `other`
    /// replaces the one in `self`.
    pub fn merge(&self, other: &OverridePayload) -> OverridePayload {
        OverridePayload {
            params: other.params.clone().or_else(|| self.params.clone()),
            basic_filter: other
                .basic_filter
                .clone()
                .or_else(|| self.basic_filter.clone()),
            scoring: other.scoring.clone().or_else(|| self.scoring.clone()),
            scoring_replace: other.scoring_replace.or(self.scoring_replace),
            scoring_directions: other
                .scoring_directions
                .clone()
                .or_else(|| self.scoring_directions.clone()),
            stop_loss: other.stop_loss.or(self.stop_loss),
            max_hold_days: other.max_hold_days.or(self.max_hold_days),
            display_limit: other.display_limit.or(self.display_limit),
        }
    }

    /// Drop the parts that are identical to the strategy's own defaults so
    /// the stored document only carries real adjustments.
    pub fn strip_defaults(
        &mut self,
        default_params: &Params,
        default_filter: &BasicFilter,
        default_scoring: &BTreeMap<String, f64>,
    ) {
        if let Some(params) = &self.params {
            let mut kept = params.clone();
            kept.retain(|key, value| default_params.get(key) != Some(value));
            self.params = if kept.is_empty() { None } else { Some(kept) };
        }
        if let Some(filter) = &self.basic_filter {
            let mut stripped = filter.clone();
            if stripped.price_min == default_filter.price_min {
                stripped.price_min = None;
            }
            if stripped.price_max == default_filter.price_max {
                stripped.price_max = None;
            }
            if stripped.market_cap_min == default_filter.market_cap_min {
                stripped.market_cap_min = None;
            }
            if stripped.market_cap_max == default_filter.market_cap_max {
                stripped.market_cap_max = None;
            }
            if stripped.float_cap_min == default_filter.float_cap_min {
                stripped.float_cap_min = None;
            }
            if stripped.amount_min == default_filter.amount_min {
                stripped.amount_min = None;
            }
            if stripped.amount_max == default_filter.amount_max {
                stripped.amount_max = None;
            }
            if stripped.turnover_pct_min == default_filter.turnover_pct_min {
                stripped.turnover_pct_min = None;
            }
            if stripped.turnover_pct_max == default_filter.turnover_pct_max {
                stripped.turnover_pct_max = None;
            }
            if stripped.exclude_st == default_filter.exclude_st {
                stripped.exclude_st = None;
            }
            if stripped.boards == default_filter.boards {
                stripped.boards = None;
            }
            self.basic_filter = if stripped == BasicFilter::default() {
                None
            } else {
                Some(stripped)
            };
        }
        if let Some(scoring) = &self.scoring {
            let mut kept = scoring.clone();
            kept.retain(|key, value| default_scoring.get(key) != Some(value));
            self.scoring = if kept.is_empty() { None } else { Some(kept) };
        }
    }
}

/// Reject overrides the engine cannot honour.
pub fn validate(payload: &OverridePayload) -> Result<(), String> {
    if let Some(scoring) = &payload.scoring {
        for (factor, weight) in scoring {
            if !weight.is_finite() {
                return Err(format!("评分权重 `{factor}` 必须是有限数"));
            }
            if *weight < 0.0 {
                return Err(format!("评分权重 `{factor}` 不能为负"));
            }
        }
    }
    if let Some(directions) = &payload.scoring_directions {
        for factor in directions.keys() {
            if let Some(scoring) = &payload.scoring {
                if !scoring.contains_key(factor) {
                    return Err(format!("评分方向引用了不存在的因子 `{factor}`"));
                }
            }
        }
    }
    if let Some(limit) = payload.display_limit {
        if limit > 10_000 {
            return Err("展示条数不能超过 10000".to_string());
        }
    }
    Ok(())
}

/// Read the stored overrides of one strategy.
pub async fn load(db: &PgPool, user_id: Uuid, strategy_id: &str) -> AppResult<OverridePayload> {
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM strategy_overrides WHERE user_id = $1 AND strategy_id = $2",
    )
    .bind(user_id)
    .bind(strategy_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("load overrides: {e}")))?;

    Ok(payload
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// Replace the stored overrides of one strategy.
pub async fn save(
    db: &PgPool,
    user_id: Uuid,
    strategy_id: &str,
    payload: &OverridePayload,
) -> AppResult<()> {
    let json = serde_json::to_value(payload)
        .map_err(|e| AppError::Internal(format!("serialize overrides: {e}")))?;
    sqlx::query(
        "INSERT INTO strategy_overrides (user_id, strategy_id, payload, updated_at)
         VALUES ($1, $2, $3::jsonb, now())
         ON CONFLICT (user_id, strategy_id) DO UPDATE
         SET payload = EXCLUDED.payload, updated_at = now()",
    )
    .bind(user_id)
    .bind(strategy_id)
    .bind(json)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("save overrides: {e}")))?;
    Ok(())
}

/// Update only the fields present in `patch`.
pub async fn patch(
    db: &PgPool,
    user_id: Uuid,
    strategy_id: &str,
    patch: &OverridePayload,
) -> AppResult<OverridePayload> {
    let current = load(db, user_id, strategy_id).await?;
    let merged = current.merge(patch);
    save(db, user_id, strategy_id, &merged).await?;
    Ok(merged)
}

/// Drop the stored overrides, restoring the strategy defaults.
pub async fn delete(db: &PgPool, user_id: Uuid, strategy_id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM strategy_overrides WHERE user_id = $1 AND strategy_id = $2")
        .bind(user_id)
        .bind(strategy_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("delete overrides: {e}")))?;
    Ok(())
}

/// Drop every override that references a strategy — used when a strategy
/// is deleted.
pub async fn delete_for_strategy(db: &PgPool, strategy_id: &str) -> AppResult<u64> {
    let affected = sqlx::query("DELETE FROM strategy_overrides WHERE strategy_id = $1")
        .bind(strategy_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("delete strategy overrides: {e}")))?
        .rows_affected();
    Ok(affected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_prefers_the_patch() {
        let base = OverridePayload {
            stop_loss: Some(0.05),
            ..Default::default()
        };
        let patch = OverridePayload {
            stop_loss: Some(0.1),
            ..Default::default()
        };
        let merged = base.merge(&patch);
        assert_eq!(merged.stop_loss, Some(0.1));
    }

    #[test]
    fn merge_keeps_untouched_fields() {
        let base = OverridePayload {
            stop_loss: Some(0.05),
            max_hold_days: Some(10),
            ..Default::default()
        };
        let patch = OverridePayload {
            stop_loss: Some(0.1),
            ..Default::default()
        };
        let merged = base.merge(&patch);
        assert_eq!(merged.stop_loss, Some(0.1));
        assert_eq!(merged.max_hold_days, Some(10));
    }

    #[test]
    fn identical_filter_keys_are_stripped() {
        let mut payload = OverridePayload {
            basic_filter: Some(BasicFilter {
                price_min: Some(3.0),
                price_max: Some(500.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let defaults = BasicFilter {
            price_min: Some(3.0),
            price_max: Some(300.0),
            ..Default::default()
        };
        payload.strip_defaults(&Params::new(), &defaults, &BTreeMap::new());
        let filter = payload.basic_filter.expect("filter kept");
        assert_eq!(filter.price_min, None);
        assert_eq!(filter.price_max, Some(500.0));
    }

    #[test]
    fn invalid_weights_are_rejected() {
        let payload = OverridePayload {
            scoring: Some(BTreeMap::from([("rsi14".to_string(), f64::NAN)])),
            ..Default::default()
        };
        assert!(validate(&payload).is_err());
    }

    #[test]
    fn empty_payload_is_valid() {
        assert!(validate(&OverridePayload::default()).is_ok());
    }

    #[test]
    fn payload_round_trips_through_json() {
        let payload = OverridePayload {
            params: Some(BTreeMap::from([("period".to_string(), json!(20))])),
            ..Default::default()
        };
        let text = serde_json::to_string(&payload).unwrap();
        let back: OverridePayload = serde_json::from_str(&text).unwrap();
        assert_eq!(back.params.unwrap().get("period"), Some(&json!(20)));
    }
}
