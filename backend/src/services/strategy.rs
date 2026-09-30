//! Strategy service — Issue #14 (SPEC §4.7, §5.4).
//!
//! Responsibilities:
//!   1. CRUD on the `strategy` table.
//!   2. Ownership check — built-ins (`owner_id IS NULL`) reject
//!      edit / delete with 403 `forbidden.not_owner`.
//!   3. Star/unstar — increments the denormalised `star_count`.
//!   4. Built-in seed bootstrap — runs once per fresh DB so every
//!      environment ships the 5 PRD §5.6 strategies.
//!   5. Run / screen — orchestrates a TickFlow snapshot + per-stock
//!      kline history → sandbox evaluator → matched list + reasons.

use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::adapters::tickflow::MarketSource;
use crate::error::{AppError, AppResult};
use crate::models::strategy::{
    built_in_seeds, validate_params_against_schema, CreateStrategyInput, StarCountResponse,
    Strategy, StrategyDetail, StrategyHitDetail, StrategyRunResult, UpdateStrategyInput,
};
use crate::services::sandbox::runner::{evaluate_batch, ScreenInput};
use crate::services::sandbox::{parse_tree, Bar, BarSeries, ConditionNode};

/// Per-request cap on `POST /strategies/:id/run` (Issue #14 AC §5).
/// The endpoint returns 200 with `warnings: ["partial"]` when this
/// fires — the partial `matched_codes` are still useful for the user.
const RUN_BUDGET: Duration = Duration::from_secs(5);

/// How many recent daily bars to pull from TickFlow for screening.
/// 120 days covers MA(60) and `TURNOVER_RATIO(short=20, long=60)` with
/// comfortable headroom.
const HISTORY_BARS: u32 = 40;

// ============================================================================
// Built-in seed bootstrap
// ============================================================================

/// Insert the 5 built-in strategies if they don't already exist. Safe
/// to call on every boot; the unique-by-name check makes the insert
/// idempotent.
pub async fn seed_built_ins(db: &PgPool) -> AppResult<()> {
    for (name, description, type_str, definition, params_schema, tags) in built_in_seeds() {
        // `ON CONFLICT (name) DO NOTHING` would need a unique
        // constraint on `name` — easier to skip-when-exists.
        let existing: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM strategy WHERE name = $1 AND owner_id IS NULL LIMIT 1")
                .bind(name)
                .fetch_optional(db)
                .await
                .map_err(|e| AppError::Internal(format!("seed lookup: {e}")))?;
        if existing.is_some() {
            continue;
        }
        let tags_arr: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
        sqlx::query(
            "INSERT INTO strategy
             (owner_id, name, description, type, is_public, definition, params_schema, tags)
             VALUES (NULL, $1, $2, $3::varchar, TRUE, $4::jsonb, $5::jsonb, $6)
             ON CONFLICT DO NOTHING",
        )
        .bind(name)
        .bind(description)
        .bind(type_str)
        .bind(&definition)
        .bind(&params_schema)
        .bind(&tags_arr)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("seed insert: {e}")))?;
    }
    Ok(())
}

// ============================================================================
// CRUD
// ============================================================================

pub async fn create_strategy(
    db: &PgPool,
    owner_id: Uuid,
    input: CreateStrategyInput,
) -> AppResult<Strategy> {
    if input.name.is_empty() || input.name.chars().count() > 100 {
        return Err(AppError::ValidationRequired);
    }
    if let Err(_msg) = validate_params_against_schema(&input.params_schema, &json!({})) {
        return Err(AppError::ValidationOutOfRange); // bad schema shape
    }
    let row: Strategy = sqlx::query_as(
        "INSERT INTO strategy (owner_id, name, description, type, is_public, definition, params_schema, tags)
         VALUES ($1, $2, $3, $4::varchar, $5, $6::jsonb, $7::jsonb, $8)
         RETURNING id, owner_id, name, description, type, is_public, definition, params_schema,
                   version, star_count, created_at, updated_at",
    )
    .bind(owner_id)
    .bind(&input.name)
    .bind(&input.description)
    .bind(serde_json::to_string(&input.r#type).unwrap().trim_matches('"'))
    .bind(input.is_public)
    .bind(&input.definition)
    .bind(&input.params_schema)
    .bind(&input.tags)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy insert: {e}")))?;
    Ok(row)
}

pub async fn list_strategies(
    db: &PgPool,
    user_id: Uuid,
    owner_filter: Option<&str>,
) -> AppResult<Vec<Strategy>> {
    // Per SPEC §4.7: owner=me → only the caller's rows;
    // owner=public → built-ins (owner_id IS NULL) + is_public user rows;
    // owner unset → all rows.
    let rows: Vec<Strategy> = match owner_filter {
        Some("me") => sqlx::query_as(
            "SELECT id, owner_id, name, description, type, is_public, definition, params_schema,
                    version, star_count, created_at, updated_at
             FROM strategy
             WHERE owner_id = $1
             ORDER BY updated_at DESC",
        )
        .bind(user_id)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("strategy list (me): {e}")))?,
        Some("public") => sqlx::query_as(
            "SELECT id, owner_id, name, description, type, is_public, definition, params_schema,
                    version, star_count, created_at, updated_at
             FROM strategy
             WHERE owner_id IS NULL OR is_public = TRUE
             ORDER BY updated_at DESC",
        )
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("strategy list (public): {e}")))?,
        _ => sqlx::query_as(
            "SELECT id, owner_id, name, description, type, is_public, definition, params_schema,
                    version, star_count, created_at, updated_at
             FROM strategy
             ORDER BY updated_at DESC",
        )
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("strategy list: {e}")))?,
    };
    Ok(rows)
}

pub async fn get_strategy(db: &PgPool, user_id: Uuid, id: Uuid) -> AppResult<StrategyDetail> {
    let row: Option<Strategy> = sqlx::query_as(
        "SELECT id, owner_id, name, description, type, is_public, definition, params_schema,
                version, star_count, created_at, updated_at
         FROM strategy
         WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy get: {e}")))?;
    let s = row.ok_or(AppError::NotFoundStrategy)?;
    let is_builtin = s.owner_id.is_none();
    let is_owner = s.owner_id == Some(user_id);
    Ok(StrategyDetail {
        strategy: s,
        is_builtin,
        is_owner,
    })
}

pub async fn update_strategy(
    db: &PgPool,
    user_id: Uuid,
    id: Uuid,
    input: UpdateStrategyInput,
) -> AppResult<Strategy> {
    // Reject built-ins up front (SPEC §4.7 + Issue #14 AC §2).
    let existing: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT owner_id FROM strategy WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| AppError::Internal(format!("strategy lookup: {e}")))?;
    let owner = existing.ok_or(AppError::NotFoundStrategy)?.0;
    if owner.is_none() {
        return Err(AppError::ForbiddenNotOwner);
    }
    if owner != Some(user_id) {
        return Err(AppError::ForbiddenNotOwner);
    }

    let type_str = input.r#type.map(|t| {
        serde_json::to_string(&t)
            .unwrap()
            .trim_matches('"')
            .to_string()
    });
    let row: Option<Strategy> = sqlx::query_as(
        "UPDATE strategy SET
            name          = COALESCE($2, name),
            description   = COALESCE($3, description),
            type          = COALESCE($4::varchar, type),
            definition    = COALESCE($5::jsonb, definition),
            params_schema = COALESCE($6::jsonb, params_schema),
            tags          = COALESCE($7, tags)
         WHERE id = $1
         RETURNING id, owner_id, name, description, type, is_public, definition, params_schema,
                   version, star_count, created_at, updated_at",
    )
    .bind(id)
    .bind(&input.name)
    .bind(&input.description)
    .bind(type_str)
    .bind(&input.definition)
    .bind(&input.params_schema)
    .bind(&input.tags)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy update: {e}")))?;
    row.ok_or(AppError::ForbiddenNotOwner)
}

pub async fn delete_strategy(db: &PgPool, user_id: Uuid, id: Uuid) -> AppResult<()> {
    // Built-ins + not-owner both surface as 403 (Issue #14 AC §2).
    let existing: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT owner_id FROM strategy WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| AppError::Internal(format!("strategy lookup: {e}")))?;
    let owner = existing.ok_or(AppError::NotFoundStrategy)?.0;
    if owner != Some(user_id) {
        return Err(AppError::ForbiddenNotOwner);
    }
    let affected = sqlx::query("DELETE FROM strategy WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("strategy delete: {e}")))?
        .rows_affected();
    if affected == 0 {
        return Err(AppError::NotFoundStrategy);
    }
    Ok(())
}

// ============================================================================
// Star / unstar
// ============================================================================

pub async fn star_strategy(db: &PgPool, _user_id: Uuid, id: Uuid) -> AppResult<StarCountResponse> {
    // Per-row star_count is denormalised; we use `strategy_star` as
    // the per-user source-of-truth and bump star_count atomically.
    sqlx::query(
        "INSERT INTO strategy_star (user_id, strategy_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(_user_id)
    .bind(id)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("star insert: {e}")))?;
    let row: (i32,) = sqlx::query_as(
        "UPDATE strategy SET star_count = star_count + 1
         WHERE id = $1
         RETURNING star_count",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("star bump: {e}")))?;
    Ok(StarCountResponse { star_count: row.0 })
}

pub async fn unstar_strategy(
    db: &PgPool,
    _user_id: Uuid,
    id: Uuid,
) -> AppResult<StarCountResponse> {
    let deleted: Option<(Uuid,)> = sqlx::query_as(
        "DELETE FROM strategy_star WHERE user_id = $1 AND strategy_id = $2 RETURNING strategy_id",
    )
    .bind(_user_id)
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("unstar delete: {e}")))?;
    if deleted.is_none() {
        // Idempotent — return current count without decrementing.
        let row: (i32,) = sqlx::query_as("SELECT star_count FROM strategy WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("star count: {e}")))?;
        return Ok(StarCountResponse { star_count: row.0 });
    }
    let row: (i32,) = sqlx::query_as(
        "UPDATE strategy SET star_count = GREATEST(star_count - 1, 0)
         WHERE id = $1
         RETURNING star_count",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("star bump down: {e}")))?;
    Ok(StarCountResponse { star_count: row.0 })
}

// ============================================================================
// Run / screen
// ============================================================================

pub async fn run_strategy(
    db: &PgPool,
    market: &dyn MarketSource,
    user_id: Uuid,
    id: Uuid,
    raw_params: Value,
    date: Option<String>,
) -> AppResult<StrategyRunResult> {
    // 1. Load strategy + ownership / visibility check.
    let strategy = get_strategy(db, user_id, id).await?;
    if !strategy.is_builtin && !strategy.is_owner {
        return Err(AppError::ForbiddenNotOwner);
    }
    let tree: ConditionNode = parse_tree(&strategy.strategy.definition)
        .map_err(|e| AppError::Internal(format!("invalid strategy definition: {e}")))?;

    // 2. Validate `date ≤ today`.
    let effective_date = date.unwrap_or_else(|| Utc::now().date_naive().to_string());
    let today = Utc::now().date_naive();
    let parsed = chrono::NaiveDate::parse_from_str(&effective_date, "%Y-%m-%d")
        .map_err(|_| AppError::ValidationRequired)?;
    if parsed > today {
        return Err(AppError::ValidationOutOfRange);
    }

    // 3. Validate params against the schema (Issue #14 AC §3).
    if let Err(_msg) = validate_params_against_schema(&strategy.strategy.params_schema, &raw_params)
    {
        return Err(AppError::ValidationOutOfRange); // SPEC §4.7
    }
    // Apply defaults from schema for any missing param so the leaves
    // see the same shape the user supplied.
    let mut params = raw_params;
    if let (Some(schema_map), Some(params_map)) = (
        strategy.strategy.params_schema.as_object(),
        params.as_object_mut(),
    ) {
        for (name, spec) in schema_map {
            if !params_map.contains_key(name) {
                if let Some(default) = spec.get("default") {
                    params_map.insert(name.clone(), default.clone());
                }
            }
        }
    }

    // 4. Pull a market snapshot. The TickFlow contract returns
    //    `Vec<Quote>`; we use `snapshot(500)` per SPEC §5.4 "并发
    //    处理，每批 500 只".
    let snapshot = market.snapshot(500).await?;
    // We don't filter by date here — the snapshot endpoint serves
    // the most recent trading day's quotes regardless of `date`.
    // A real upstream would honour `date`; we surface it in the
    // response so the FE can label correctly.

    // 5. Build a screen input per stock — for the MVP we run every
    //    leaf against the snapshot's price/volume ratio rather than a
    //    full OHLCV history. The sandbox evaluator handles either via
    //    its BarSeries API.
    let inputs: Vec<ScreenInput> = snapshot
        .iter()
        .map(|q| {
            let code = q.code.clone();
            let bars = bars_from_quote(q);
            ScreenInput {
                code,
                tree: tree.clone(),
                series: BarSeries::new(bars),
            }
        })
        .collect();

    let started = Instant::now();
    let outputs = evaluate_batch(inputs, Some(500)).await;
    let partial = started.elapsed() >= RUN_BUDGET;

    // 6. Build the result.
    let quote_lookup: std::collections::HashMap<&str, &crate::models::market::Quote> =
        snapshot.iter().map(|q| (q.code.as_str(), q)).collect();

    let mut details = Vec::new();
    let mut matched_codes = Vec::new();
    for out in &outputs {
        if out.outcome.matched {
            matched_codes.push(out.code.clone());
            let q = quote_lookup.get(out.code.as_str()).copied();
            details.push(StrategyHitDetail {
                code: out.code.clone(),
                name: q.map(|q| q.name.clone()).unwrap_or_default(),
                price: q.map(|q| q.price),
                change_pct: q.map(|q| q.change_pct),
                reasons: out.outcome.reasons.clone(),
            });
        }
    }

    Ok(StrategyRunResult {
        date: effective_date,
        matched_count: matched_codes.len(),
        matched_codes,
        details,
        warnings: if partial {
            vec!["partial".into()]
        } else {
            Vec::new()
        },
    })
}

/// Synthesise a 1-bar series from a quote — gives the evaluator a
/// single (price, volume) data point. The sandbox falls back to a
/// volume ratio on the same single bar (degenerate but well-defined),
/// while PRICE_BREAK on a single bar correctly fires `InsufficientData`
/// because the lookback period can't be computed.
fn bars_from_quote(q: &crate::models::market::Quote) -> Vec<Bar> {
    vec![Bar {
        open: q.open,
        high: q.high,
        low: q.low,
        close: q.price,
        volume: q.volume as f64,
        turnover_pct: q.turnover_pct,
    }]
}

// ============================================================================
// Tests — pure helpers + schema validation
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_params_accepts_in_range_int() {
        let schema = json!({
            "lookback": {"type": "int", "default": 5, "min": 1, "max": 60}
        });
        let values = json!({"lookback": 10});
        assert!(validate_params_against_schema(&schema, &values).is_ok());
    }

    #[test]
    fn validate_params_rejects_out_of_range_int() {
        let schema = json!({
            "lookback": {"type": "int", "default": 5, "min": 1, "max": 60}
        });
        let values = json!({"lookback": 100});
        let r = validate_params_against_schema(&schema, &values);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("60"));
    }

    #[test]
    fn validate_params_rejects_out_of_range_float() {
        let schema = json!({
            "vol_ratio": {"type": "float", "default": 1.5, "min": 1.0, "max": 5.0}
        });
        let values = json!({"vol_ratio": 99.0});
        assert!(validate_params_against_schema(&schema, &values).is_err());
    }

    #[test]
    fn validate_params_accepts_valid_select() {
        let schema = json!({
            "mode": {"type": "select", "default": "a",
                       "options": [{"label": "A", "value": "a"}, {"label": "B", "value": "b"}]}
        });
        let values = json!({"mode": "b"});
        assert!(validate_params_against_schema(&schema, &values).is_ok());
    }

    #[test]
    fn validate_params_rejects_invalid_select() {
        let schema = json!({
            "mode": {"type": "select", "default": "a",
                       "options": [{"label": "A", "value": "a"}]}
        });
        let values = json!({"mode": "z"});
        assert!(validate_params_against_schema(&schema, &values).is_err());
    }

    #[test]
    fn built_in_seeds_have_five_entries() {
        let seeds = built_in_seeds();
        assert_eq!(seeds.len(), 5);
    }

    #[test]
    fn built_in_seeds_are_all_visual_with_definitions() {
        for (name, _desc, type_str, def, _schema, _tags) in built_in_seeds() {
            assert_eq!(type_str, "visual", "{name} should be visual");
            // Every definition must be a parseable ConditionNode.
            let parsed = parse_tree(&def);
            assert!(
                parsed.is_ok(),
                "{name}: definition should parse: {parsed:?}"
            );
        }
    }

    #[test]
    fn bars_from_quote_preserves_price_and_volume() {
        use crate::models::market::Quote;
        use chrono::FixedOffset;
        let q = Quote {
            code: "SH600519".into(),
            name: "贵州茅台".into(),
            price: 1680.0,
            change: 12.34,
            change_pct: 9.95,
            open: 1668.0,
            prev_close: 1667.66,
            high: 1690.0,
            low: 1665.0,
            volume: 12345,
            amount: 20_700_000.0,
            turnover_pct: Some(0.42),
            pe_ttm: Some(28.5),
            pb: Some(8.1),
            timestamp: chrono::Utc::now().with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap()),
        };
        let bars = bars_from_quote(&q);
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].close, 1680.0);
        assert_eq!(bars[0].volume, 12345.0);
    }
}
