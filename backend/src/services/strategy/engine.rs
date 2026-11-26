//! The selection engine — run a strategy against the whole market.
//!
//! The flow is: resolve the effective configuration, load the history the
//! strategy needs, filter the universe, evaluate the entry conditions,
//! score the survivors and return them ordered.

use std::collections::BTreeMap;
use std::time::Instant;

use chrono::NaiveDate;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

use super::cache;
use super::data;
use super::eval::{evaluate, EvalOutcome};
use super::factors::FactorCtx;
use super::filters::{passes, InstrumentFacts};
use super::overrides::{self, OverridePayload};
use super::registry::Registry;
use super::scoring;
use super::types::{
    BasicFilter, Comparator, Params, ScoreDirection, StrategyCondition, StrategyDefinition,
};

/// Everything a run needs.
#[derive(Debug, Clone, Default)]
pub struct RunRequest {
    pub strategy_id: String,
    pub params: Option<Params>,
    pub as_of: Option<String>,
    pub limit: Option<usize>,
    pub order_by: Option<String>,
    pub descending: Option<bool>,
}

/// One matched instrument.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyRow {
    pub code: String,
    pub name: String,
    pub price: Option<f64>,
    pub change_pct: Option<f64>,
    pub amount: Option<f64>,
    pub turnover_pct: Option<f64>,
    pub market_cap: Option<f64>,
    pub score: f64,
    pub reasons: Vec<String>,
}

/// The result of one strategy run.
#[derive(Debug, Clone, Serialize)]
pub struct RunOutcome {
    pub strategy_id: String,
    pub as_of: NaiveDate,
    pub rows: Vec<StrategyRow>,
    /// Number of matches before the result was truncated.
    pub total: usize,
    /// Effective weights of the scoring factors.
    pub weights: BTreeMap<String, f64>,
    pub elapsed_ms: i64,
}

/// The configuration a run actually uses.
#[derive(Debug, Clone)]
pub struct EffectiveConfig {
    pub params: Params,
    pub basic_filter: BasicFilter,
    pub scoring: BTreeMap<String, f64>,
    pub scoring_directions: BTreeMap<String, ScoreDirection>,
    pub display_limit: Option<usize>,
}

/// Resolve the effective configuration of a strategy.
///
/// Parameters are layered strategy defaults → stored overrides → request
/// parameters. The baseline filter is layered engine defaults → strategy
/// declaration → stored overrides.
pub fn resolve_config(
    def: &StrategyDefinition,
    stored: &OverridePayload,
    request_params: Option<&Params>,
) -> EffectiveConfig {
    let mut params = def.default_params();
    if let Some(stored_params) = &stored.params {
        for (k, v) in stored_params {
            params.insert(k.clone(), v.clone());
        }
    }
    if let Some(request_params) = request_params {
        for (k, v) in request_params {
            params.insert(k.clone(), v.clone());
        }
    }

    let basic_filter = BasicFilter::engine_defaults()
        .merge(&def.basic_filter)
        .merge(&stored.basic_filter.clone().unwrap_or_default());

    let scoring = if stored.scoring_replace.unwrap_or(false) {
        stored.scoring.clone().unwrap_or_default()
    } else {
        let mut merged = def.scoring.clone();
        if let Some(over) = &stored.scoring {
            for (k, v) in over {
                merged.insert(k.clone(), *v);
            }
        }
        merged
    };

    let mut scoring_directions = def.scoring_directions.clone();
    if let Some(over) = &stored.scoring_directions {
        for (k, v) in over {
            scoring_directions.insert(k.clone(), *v);
        }
    }

    EffectiveConfig {
        params,
        basic_filter,
        scoring,
        scoring_directions,
        display_limit: stored.display_limit,
    }
}

/// A strategy that is ready to run — its definition, its effective
/// configuration and the trading day it runs on.
pub struct Prepared {
    pub def: StrategyDefinition,
    pub config: EffectiveConfig,
    pub as_of: NaiveDate,
    pub bars: usize,
}

/// Resolve everything a run needs except the market data.
pub async fn prepare(
    db: &PgPool,
    registry: &Registry,
    user_id: Uuid,
    req: &RunRequest,
) -> AppResult<Prepared> {
    let registered = registry
        .get(&req.strategy_id)
        .ok_or(AppError::NotFoundStrategy)?;
    let def = registered.def.clone();

    let stored = overrides::load(db, user_id, &req.strategy_id).await?;
    let config = resolve_config(&def, &stored, req.params.as_ref());

    let as_of = match &req.as_of {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .map_err(|_| AppError::ValidationRequired)?,
        None => data::latest_trade_date(db)
            .await?
            .ok_or(AppError::StrategyNoMarketData)?,
    };

    let bars = super::registry::required_history_bars(&def, &config.params);
    Ok(Prepared {
        def,
        config,
        as_of,
        bars,
    })
}

/// Run one strategy and store the result in the cache.
pub async fn run(
    db: &PgPool,
    registry: &Registry,
    user_id: Uuid,
    req: &RunRequest,
) -> AppResult<RunOutcome> {
    let prepared = prepare(db, registry, user_id, req).await?;
    let market = data::load_window(
        db,
        prepared.as_of,
        prepared.bars,
        &prepared.def.asset_types,
    )
    .await?;
    run_with_market(db, user_id, req, &prepared, &market).await
}

/// Run one strategy against an already loaded market.
pub async fn run_with_market(
    db: &PgPool,
    user_id: Uuid,
    req: &RunRequest,
    prepared: &Prepared,
    market: &data::MarketData,
) -> AppResult<RunOutcome> {
    let started = Instant::now();
    let def = &prepared.def;
    let config = &prepared.config;

    let candidates = scan(market, def, config);
    let total = candidates.len();

    let values: Vec<BTreeMap<String, Option<f64>>> =
        candidates.iter().map(|c| c.factors.clone()).collect();
    let outcome = scoring::apply(&values, &config.scoring, &config.scoring_directions);

    let mut scored: Vec<(StrategyRow, f64)> = candidates
        .into_iter()
        .zip(outcome.scores)
        .map(|(c, score)| (c.into_row(score), score))
        .collect();

    let descending = req.descending.unwrap_or(true);
    let order_by = req.order_by.clone().unwrap_or_else(|| "score".to_string());
    sort_rows(&mut scored, &order_by, descending);

    let limit = config
        .display_limit
        .filter(|n| *n > 0)
        .or(req.limit)
        .unwrap_or(usize::MAX);
    let rows: Vec<StrategyRow> = scored
        .into_iter()
        .take(limit)
        .map(|(row, _)| row)
        .collect();

    let elapsed_ms = started.elapsed().as_millis() as i64;
    let result = RunOutcome {
        strategy_id: req.strategy_id.clone(),
        as_of: prepared.as_of,
        rows,
        total,
        weights: outcome.weights,
        elapsed_ms,
    };

    let rows_json = serde_json::to_value(&result.rows)
        .map_err(|e| AppError::Internal(format!("serialize rows: {e}")))?;
    cache::save(
        db,
        user_id,
        &req.strategy_id,
        prepared.as_of,
        &rows_json,
        total,
        elapsed_ms,
    )
    .await?;

    Ok(result)
}

/// The outcome of a batch run.
#[derive(Debug, Clone, Serialize)]
pub struct RunAllOutcome {
    pub as_of: Option<NaiveDate>,
    /// Hit count per strategy.
    pub results: BTreeMap<String, RunAllEntry>,
    /// Strategies that failed, with the reason.
    pub errors: Vec<RunAllError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunAllEntry {
    pub total: usize,
    pub elapsed_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunAllError {
    pub strategy_id: String,
    pub error: String,
}

/// Run every strategy that matches the filters. A failing strategy does
/// not stop the others.
pub async fn run_all(
    db: &PgPool,
    registry: &Registry,
    user_id: Uuid,
    asset_type: Option<&str>,
    timeframe: Option<&str>,
    as_of: Option<&str>,
) -> AppResult<RunAllOutcome> {
    let strategies = registry.list(asset_type, timeframe, false);
    let mut results = BTreeMap::new();
    let mut errors = Vec::new();
    let mut last_date = None;

    // Every strategy is prepared first so the market window is loaded
    // once for the whole batch instead of once per strategy.
    let mut prepared: Vec<(RunRequest, Prepared)> = Vec::new();
    for strategy in &strategies {
        let req = RunRequest {
            strategy_id: strategy.def.id.clone(),
            as_of: as_of.map(|s| s.to_string()),
            ..Default::default()
        };
        match prepare(db, registry, user_id, &req).await {
            Ok(p) => prepared.push((req, p)),
            Err(e) => errors.push(RunAllError {
                strategy_id: strategy.def.id.clone(),
                error: e.to_string(),
            }),
        }
    }

    if prepared.is_empty() {
        return Ok(RunAllOutcome {
            as_of: None,
            results,
            errors,
        });
    }

    let bars = prepared.iter().map(|(_, p)| p.bars).max().unwrap_or(60);
    let asset_types: Vec<String> = prepared
        .iter()
        .flat_map(|(_, p)| p.def.asset_types.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let as_of = prepared[0].1.as_of;
    let market = data::load_window(db, as_of, bars, &asset_types).await?;

    for (req, p) in prepared {
        match run_with_market(db, user_id, &req, &p, &market).await {
            Ok(outcome) => {
                last_date = Some(outcome.as_of);
                results.insert(
                    req.strategy_id.clone(),
                    RunAllEntry {
                        total: outcome.total,
                        elapsed_ms: outcome.elapsed_ms,
                    },
                );
            }
            Err(e) => errors.push(RunAllError {
                strategy_id: req.strategy_id.clone(),
                error: e.to_string(),
            }),
        }
    }

    Ok(RunAllOutcome {
        as_of: last_date,
        results,
        errors,
    })
}

/// A matched instrument before it is turned into a response row.
struct Candidate {
    code: String,
    name: String,
    price: f64,
    change_pct: Option<f64>,
    amount: f64,
    turnover_pct: Option<f64>,
    market_cap: Option<f64>,
    reasons: Vec<String>,
    factors: BTreeMap<String, Option<f64>>,
}

impl Candidate {
    fn into_row(self, score: f64) -> StrategyRow {
        StrategyRow {
            code: self.code,
            name: self.name,
            price: finite(self.price),
            change_pct: self.change_pct.and_then(finite),
            amount: finite(self.amount),
            turnover_pct: self.turnover_pct.and_then(finite),
            market_cap: self.market_cap.and_then(finite),
            score: finite(score).unwrap_or(0.0),
            reasons: self.reasons,
        }
    }
}

/// Replace a non-finite value with `None` so the response stays valid JSON.
fn finite(value: f64) -> Option<f64> {
    if value.is_finite() {
        Some(value)
    } else {
        None
    }
}

/// Filter the universe and evaluate the entry conditions.
fn scan(
    market: &data::MarketData,
    def: &StrategyDefinition,
    config: &EffectiveConfig,
) -> Vec<Candidate> {
    let items: Vec<(&String, &data::SymbolSeries)> = market.series.iter().collect();
    let filter = config.basic_filter.clone();
    let entry = def
        .entry
        .as_ref()
        .map(|c| super::types::substitute_params(c, &config.params));

    items
        .par_iter()
        .filter_map(|(code, series)| {
            let profile = market.profiles.get(*code)?;
            let last = series.bars.last()?;
            let facts = InstrumentFacts {
                code: profile.code.clone(),
                name: profile.name.clone(),
                asset_type: profile.asset_type.clone(),
                board: super::filters::board_of(&profile.code),
                price: last.close,
                amount: last.amount,
                turnover_pct: last.turnover_pct,
                market_cap: profile.total_shares.map(|s| last.close * s),
                float_cap: profile.float_shares.map(|s| last.close * s),
                is_st: profile.is_st || super::filters::is_st_name(&profile.name),
            };
            if !passes(&filter, &facts) {
                return None;
            }

            let ctx = FactorCtx::with_profile(
                &series.bars,
                crate::services::strategy::factors::ProfileFacts {
                    pe_ttm: profile.pe_ttm,
                    pb: profile.pb,
                    market_cap: facts.market_cap,
                    float_cap: facts.float_cap,
                },
            );
            let outcome = match &entry {
                Some(cond) => evaluate(cond, &ctx),
                None => EvalOutcome {
                    matched: true,
                    ..Default::default()
                },
            };
            if !outcome.matched {
                return None;
            }

            let mut factors = BTreeMap::new();
            for factor in config.scoring.keys() {
                factors.insert(factor.clone(), ctx.latest(factor, &Params::new()));
            }

            Some(Candidate {
                code: profile.code.clone(),
                name: profile.name.clone(),
                price: last.close,
                change_pct: ctx.latest("change_pct", &Params::new()),
                amount: last.amount,
                turnover_pct: last.turnover_pct,
                market_cap: facts.market_cap,
                reasons: outcome.reasons,
                factors,
            })
        })
        .collect()
}

/// Order the scored rows.
fn sort_rows(rows: &mut [(StrategyRow, f64)], order_by: &str, descending: bool) {
    let key_of = |row: &StrategyRow, score: f64| -> f64 {
        match order_by {
            "score" => score,
            "price" => row.price.unwrap_or(f64::NEG_INFINITY),
            "change_pct" => row.change_pct.unwrap_or(f64::NEG_INFINITY),
            "amount" => row.amount.unwrap_or(f64::NEG_INFINITY),
            "turnover_pct" => row.turnover_pct.unwrap_or(f64::NEG_INFINITY),
            "market_cap" => row.market_cap.unwrap_or(f64::NEG_INFINITY),
            _ => f64::NEG_INFINITY,
        }
    };
    rows.sort_by(|a, b| {
        let ka = key_of(&a.0, a.1);
        let kb = key_of(&b.0, b.1);
        let ordering = ka
            .partial_cmp(&kb)
            .unwrap_or(std::cmp::Ordering::Equal);
        let ordering = if descending { ordering.reverse() } else { ordering };
        ordering.then_with(|| a.0.code.cmp(&b.0.code))
    });
}

/// Parse an `as_of` parameter, rejecting anything but `YYYY-MM-DD`.
pub fn parse_as_of(raw: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| AppError::ValidationRequired)
}

/// Serialize the rows of a run for the cache.
pub fn rows_to_json(rows: &[StrategyRow]) -> AppResult<Value> {
    serde_json::to_value(rows).map_err(|e| AppError::Internal(format!("serialize rows: {e}")))
}

/// A leaf that compares a factor against a constant — used by the tests
/// and by callers that build a condition tree programmatically.
pub fn constant_leaf(factor: &str, op: Comparator, value: f64) -> StrategyCondition {
    StrategyCondition::Leaf(super::types::ConditionLeaf {
        factor: factor.to_string(),
        op,
        value: Some(Value::from(value)),
        value_factor: None,
        params: Params::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::types::ScoreDirection;

    fn def() -> StrategyDefinition {
        StrategyDefinition {
            id: "demo".into(),
            name: "demo".into(),
            description: String::new(),
            asset_types: vec!["stock".into()],
            timeframes: vec!["1d".into()],
            tags: Vec::new(),
            category: Default::default(),
            research_only: false,
            params: Vec::new(),
            basic_filter: BasicFilter::default(),
            entry: None,
            exit: None,
            stop_loss: None,
            max_hold_days: None,
            lookback_days: None,
            scoring: BTreeMap::from([("rsi14".to_string(), 1.0)]),
            scoring_directions: BTreeMap::from([("rsi14".to_string(), ScoreDirection::Low)]),
        }
    }

    #[test]
    fn request_parameters_win_over_stored_ones() {
        let d = def();
        let stored = OverridePayload {
            params: Some(BTreeMap::from([("period".to_string(), serde_json::json!(10))])),
            ..Default::default()
        };
        let request = BTreeMap::from([("period".to_string(), serde_json::json!(30))]);
        let cfg = resolve_config(&d, &stored, Some(&request));
        assert_eq!(cfg.params.get("period"), Some(&serde_json::json!(30)));
    }

    #[test]
    fn filter_layers_engine_defaults_strategy_and_override() {
        let mut d = def();
        d.basic_filter.price_min = Some(5.0);
        let stored = OverridePayload {
            basic_filter: Some(BasicFilter {
                price_min: Some(8.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.basic_filter.price_min, Some(8.0));
        // Untouched engine defaults survive.
        assert_eq!(cfg.basic_filter.price_max, Some(300.0));
    }

    #[test]
    fn scoring_replace_swaps_the_whole_table() {
        let mut d = def();
        d.scoring.insert("momentum20".to_string(), 0.5);
        let stored = OverridePayload {
            scoring: Some(BTreeMap::from([("rsi14".to_string(), 2.0)])),
            scoring_replace: Some(true),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.scoring.len(), 1);
        assert_eq!(cfg.scoring.get("rsi14"), Some(&2.0));
    }

    #[test]
    fn scoring_merge_keeps_the_default_factors() {
        let mut d = def();
        d.scoring.insert("momentum20".to_string(), 0.5);
        let stored = OverridePayload {
            scoring: Some(BTreeMap::from([("rsi14".to_string(), 2.0)])),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.scoring.len(), 2);
    }

    #[test]
    fn as_of_must_be_a_date() {
        assert!(parse_as_of("2024-01-02").is_ok());
        assert!(parse_as_of("not-a-date").is_err());
    }
}
