//! Strategy result cache.
//!
//! A run is expensive enough that the strategy page reads the last result
//! instead of recomputing it on every visit. The cache is per user because
//! the scoring depends on the user's own overrides.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// One cached strategy result.
#[derive(Debug, Clone)]
pub struct CachedResult {
    pub strategy_id: String,
    pub trade_date: NaiveDate,
    pub total: usize,
    pub rows: Value,
    pub elapsed_ms: i64,
    pub updated_at: DateTime<Utc>,
}

/// Store the result of one strategy run.
pub async fn save(
    db: &PgPool,
    user_id: Uuid,
    strategy_id: &str,
    trade_date: NaiveDate,
    rows: &Value,
    total: usize,
    elapsed_ms: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO strategy_cache
            (user_id, strategy_id, trade_date, as_of, total, rows, elapsed_ms)
         VALUES ($1, $2, $3, now(), $4, $5::jsonb, $6)
         ON CONFLICT (user_id, strategy_id, trade_date) DO UPDATE SET
            as_of = now(), total = EXCLUDED.total, rows = EXCLUDED.rows,
            elapsed_ms = EXCLUDED.elapsed_ms",
    )
    .bind(user_id)
    .bind(strategy_id)
    .bind(trade_date)
    .bind(total as i64)
    .bind(rows)
    .bind(elapsed_ms)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("save strategy cache: {e}")))?;
    Ok(())
}

/// The cached results of the most recent trading day.
pub async fn load_latest(
    db: &PgPool,
    user_id: Uuid,
) -> AppResult<Option<(NaiveDate, BTreeMap<String, CachedResult>)>> {
    let trade_date: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MAX(trade_date) FROM strategy_cache WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("load strategy cache: {e}")))?;

    let Some(trade_date) = trade_date else {
        return Ok(None);
    };

    let rows: Vec<(String, NaiveDate, i32, Value, i32, DateTime<Utc>)> = sqlx::query_as(
        "SELECT strategy_id, trade_date, total, rows, elapsed_ms, as_of
         FROM strategy_cache WHERE user_id = $1 AND trade_date = $2",
    )
    .bind(user_id)
    .bind(trade_date)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load strategy cache rows: {e}")))?;

    let mut map = BTreeMap::new();
    for (strategy_id, trade_date, total, rows, elapsed_ms, as_of) in rows {
        map.insert(
            strategy_id.clone(),
            CachedResult {
                strategy_id,
                trade_date,
                total: total as usize,
                rows,
                elapsed_ms: elapsed_ms as i64,
                updated_at: as_of,
            },
        );
    }
    Ok(Some((trade_date, map)))
}

/// The cached result of one strategy.
pub async fn load_one(
    db: &PgPool,
    user_id: Uuid,
    strategy_id: &str,
) -> AppResult<Option<CachedResult>> {
    let row: Option<(String, NaiveDate, i32, Value, i32, DateTime<Utc>)> = sqlx::query_as(
        "SELECT strategy_id, trade_date, total, rows, elapsed_ms, as_of
         FROM strategy_cache
         WHERE user_id = $1 AND strategy_id = $2
         ORDER BY trade_date DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(strategy_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("load strategy cache row: {e}")))?;

    Ok(row.map(
        |(strategy_id, trade_date, total, rows, elapsed_ms, as_of)| CachedResult {
            strategy_id,
            trade_date,
            total: total as usize,
            rows,
            elapsed_ms: elapsed_ms as i64,
            updated_at: as_of,
        },
    ))
}

/// Drop the cached results of one strategy.
pub async fn clear_strategy(db: &PgPool, user_id: Uuid, strategy_id: &str) -> AppResult<u64> {
    let affected =
        sqlx::query("DELETE FROM strategy_cache WHERE user_id = $1 AND strategy_id = $2")
            .bind(user_id)
            .bind(strategy_id)
            .execute(db)
            .await
            .map_err(|e| AppError::Internal(format!("clear strategy cache: {e}")))?
            .rows_affected();
    Ok(affected)
}

/// Drop every cached result of a user.
pub async fn clear_all(db: &PgPool, user_id: Uuid) -> AppResult<u64> {
    let affected = sqlx::query("DELETE FROM strategy_cache WHERE user_id = $1")
        .bind(user_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("clear strategy cache: {e}")))?
        .rows_affected();
    Ok(affected)
}

/// Drop every cached result of every user — used when the registry is
/// reloaded and the strategies may have changed.
pub async fn clear_global(db: &PgPool) -> AppResult<u64> {
    let affected = sqlx::query("DELETE FROM strategy_cache")
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("clear strategy cache: {e}")))?
        .rows_affected();
    Ok(affected)
}
