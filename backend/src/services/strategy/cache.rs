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

/// The newest trading day the user has a cached result for.
pub async fn latest_trade_date(db: &PgPool, user_id: Uuid) -> AppResult<Option<NaiveDate>> {
    let trade_date: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MAX(trade_date) FROM strategy_cache WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("load strategy cache: {e}")))?;
    Ok(trade_date)
}

/// The cached results of **one** trading day, optionally narrowed to a set
/// of strategies.
///
/// ★ 合并视图的口径是**一天 + 一个范围** —— 混进别的日期就是「价格是
///   这天的、指标是那天的」，页面上看不出来但数字是错的。
pub async fn load_day(
    db: &PgPool,
    user_id: Uuid,
    trade_date: NaiveDate,
    ids: Option<&[String]>,
) -> AppResult<BTreeMap<String, CachedResult>> {
    let rows: Vec<(String, NaiveDate, i32, Value, i32, DateTime<Utc>)> = match ids {
        Some(ids) if !ids.is_empty() => {
            sqlx::query_as(
                "SELECT strategy_id, trade_date, total, rows, elapsed_ms, as_of
                 FROM strategy_cache
                 WHERE user_id = $1 AND trade_date = $2 AND strategy_id = ANY($3)",
            )
            .bind(user_id)
            .bind(trade_date)
            .bind(ids.to_vec())
            .fetch_all(db)
            .await
        }
        _ => {
            sqlx::query_as(
                "SELECT strategy_id, trade_date, total, rows, elapsed_ms, as_of
                 FROM strategy_cache WHERE user_id = $1 AND trade_date = $2",
            )
            .bind(user_id)
            .bind(trade_date)
            .fetch_all(db)
            .await
        }
    }
    .map_err(|e| AppError::Internal(format!("load strategy cache rows: {e}")))?;

    Ok(rows.into_iter().map(into_cached).collect())
}

/// The **latest** cached result of every strategy — each strategy's own
/// newest row, not the shared `MAX(trade_date)` batch.
///
/// ★ 口径：`load_latest` 取的是**所有策略里最新的一天**，于是「前几天
///   跑过、今天没跑」的策略会**整张消失** —— 卡片上写「待计算」，而它
///   其实有结果（只是旧了一天）。摘要（卡片上的命中数）要的是**每个
///   策略自己的最新一次**。
pub async fn load_latest_per_strategy(
    db: &PgPool,
    user_id: Uuid,
) -> AppResult<BTreeMap<String, CachedResult>> {
    let rows: Vec<(String, NaiveDate, i32, Value, i32, DateTime<Utc>)> = sqlx::query_as(
        "SELECT DISTINCT ON (strategy_id)
                strategy_id, trade_date, total, rows, elapsed_ms, as_of
         FROM strategy_cache WHERE user_id = $1
         ORDER BY strategy_id, trade_date DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load strategy cache summary: {e}")))?;

    Ok(rows.into_iter().map(into_cached).collect())
}

/// One row of `strategy_cache` into the cached result.
fn into_cached(
    (strategy_id, trade_date, total, rows, elapsed_ms, as_of): (
        String,
        NaiveDate,
        i32,
        Value,
        i32,
        DateTime<Utc>,
    ),
    ) -> (String, CachedResult) {
    let entry = CachedResult {
        strategy_id: strategy_id.clone(),
        trade_date,
        total: total as usize,
        rows,
        elapsed_ms: elapsed_ms as i64,
        updated_at: as_of,
    };
    (strategy_id, entry)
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
