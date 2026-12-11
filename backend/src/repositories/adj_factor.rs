//! `adj_factor` / `adj_factor_sync_log` —— 除权事件与同步审计的 SQL。
//!
//! ★ 表按**事件行**存:provider 只给**单事件比值** `ex_factor`,
//!   累积链 `cum_factor` 由消费方按事件顺序连乘后写回(方案 §9.1)。
//! ★ 同步审计表是**必需**的:provider 会**静默丢弃**推不出的除权事件
//!   (`fuyao/mapping.rs:187` 的 `continue`),丢事件 ≠ 缺行 —— 累积链少乘
//!   一段,qfq 价错但库里看起来「有数据」。

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::market::{AdjFactorRecord, AdjFactorUpsert, AdjSyncLogEntry};

/// Write one instrument's events, replacing what is stored for that code.
///
/// The rows are written in one transaction: a half-written chain would
/// leave the cumulative factor inconsistent, and an inconsistent chain
/// silently produces wrong qfq prices (方案 §8.3 的装载层校验)。
pub async fn replace_events(
    pool: &PgPool,
    code: &str,
    source: &str,
    events: &[AdjFactorUpsert],
) -> AppResult<u64> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| AppError::Internal(format!("adj_factor tx: {e}")))?;

    sqlx::query("DELETE FROM adj_factor WHERE code = $1")
        .bind(code)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("adj_factor delete: {e}")))?;

    let mut written = 0u64;
    for ev in events {
        let res = sqlx::query(
            "INSERT INTO adj_factor (code, trade_date, ex_factor, cum_factor, source)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(code)
        .bind(ev.trade_date)
        .bind(ev.ex_factor)
        .bind(ev.cum_factor)
        .bind(source)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("adj_factor insert: {e}")))?;
        written += res.rows_affected();
    }

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("adj_factor commit: {e}")))?;
    Ok(written)
}

/// Load one instrument's events in date order.
///
/// `from` / `to` bound the **ex-date**. The cumulative factor of an event
/// depends on every earlier event, so a windowed load must still be
/// re-based by the caller before it is used for a price view.
pub async fn load_events(
    pool: &PgPool,
    code: &str,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
) -> AppResult<Vec<AdjFactorRecord>> {
    let rows: Vec<(String, NaiveDate, f64, f64, String)> = sqlx::query_as(
        "SELECT code, trade_date, ex_factor::float8, cum_factor::float8, source
         FROM adj_factor
         WHERE code = $1
           AND ($2::date IS NULL OR trade_date >= $2)
           AND ($3::date IS NULL OR trade_date <= $3)
         ORDER BY trade_date ASC",
    )
    .bind(code)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| AppError::Internal(format!("load adj factors: {e}")))?;

    Ok(rows
        .into_iter()
        .map(
            |(code, trade_date, ex_factor, cum_factor, source)| AdjFactorRecord {
                code,
                trade_date,
                ex_factor,
                cum_factor,
                source,
            },
        )
        .collect())
}

/// Load the events of **many** instruments in one query.
///
/// ★ The backtest needs the chains of the **whole pool** —— 逐只查会
///   把装载时间从一次查询变成 N 次（N = 股票池大小）。
/// ★ 返回值按 code 分组，**没有事件**的标的**不在结果里** —— 调用方
///   拿不到链不等于链是空的：空链有两种含义（「没有除权事件」与
///   「没同步过」），区别由调用方按数据集代次判断。
pub async fn load_events_in(
    pool: &PgPool,
    codes: &[String],
) -> AppResult<std::collections::HashMap<String, Vec<AdjFactorRecord>>> {
    let mut out: std::collections::HashMap<String, Vec<AdjFactorRecord>> =
        std::collections::HashMap::new();
    if codes.is_empty() {
        return Ok(out);
    }
    let rows: Vec<(String, NaiveDate, f64, f64, String)> = sqlx::query_as(
        "SELECT code, trade_date, ex_factor::float8, cum_factor::float8, source
         FROM adj_factor
         WHERE code = ANY($1)
         ORDER BY code ASC, trade_date ASC",
    )
    .bind(codes)
    .fetch_all(pool)
    .await
    .map_err(|e| AppError::Internal(format!("load adj factors (pool): {e}")))?;

    for (code, trade_date, ex_factor, cum_factor, source) in rows {
        out.entry(code.clone()).or_default().push(AdjFactorRecord {
            code,
            trade_date,
            ex_factor,
            cum_factor,
            source,
        });
    }
    Ok(out)
}

/// The number of corporate-action events in the **whole** store.
///
/// ★ 用来判断「除权因子这套数据到底有没有」：表**完全空**说明同步
///   从没拿到过数据（上游没接通 / 没跑过），这时候「链为空」分不清
///   是「没有除权事件」还是「根本没有数据」（方案 §14 的「未回填区间
///   明确报错，不静默用不复权价」）。
pub async fn total_events(pool: &PgPool) -> AppResult<i64> {
    let total: (i64,) = sqlx::query_as("SELECT COUNT(*)::bigint FROM adj_factor")
        .fetch_one(pool)
        .await
        .map_err(|e| AppError::Internal(format!("count adj factors: {e}")))?;
    Ok(total.0)
}

/// Append one sync-audit row.
pub async fn record_sync_log(pool: &PgPool, entry: &AdjSyncLogEntry) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO adj_factor_sync_log
             (code, events_total, events_emitted, events_dropped, dropped_reasons, source)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&entry.code)
    .bind(entry.events_total)
    .bind(entry.events_emitted)
    .bind(entry.events_dropped)
    .bind(serde_json::to_value(&entry.dropped_reasons).unwrap_or_else(|_| serde_json::json!([])))
    .bind(&entry.source)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("adj_factor sync log: {e}")))?;
    Ok(())
}

/// How many corporate-action dates are **still missing** a factor for
/// one code.
///
/// A drop that a later sync managed to resolve is not a problem any more —
/// the factor is in `adj_factor` now. So the count is over the **distinct
/// missing ex-dates**, not over the log rows: the same event may be
/// reported as dropped by several sync rounds.
///
/// A non-zero count means the stored chain is **missing a link**: the
/// cumulative factor is short by one multiplication and every qfq price
/// after that date is wrong. Callers must refuse to serve qfq/hfq prices
/// for such a code rather than hand out plausible-looking numbers
/// (方案 §12.2 场景 17)。
pub async fn dropped_total(pool: &PgPool, code: &str) -> AppResult<i64> {
    let total: Option<i64> = sqlx::query_scalar(
        // ★ The JSON key is `trade_date` — the serde field name of
        //   `AdjFactorDrop`. Reading `date` instead yields NULL for every
        //   row, `COUNT(DISTINCT NULL)` is 0, and the 「缺一环」 guard
        //   silently never fires: the loader would serve qfq prices with a
        //   missing link (方案 §12.2 场景 17).
        "SELECT COUNT(DISTINCT (d.value->>'trade_date')::date)::bigint
         FROM adj_factor_sync_log l
         CROSS JOIN LATERAL jsonb_array_elements(l.dropped_reasons) AS d(value)
         WHERE l.code = $1
           AND d.value->>'trade_date' IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM adj_factor a
               WHERE a.code = l.code
                 AND a.trade_date = (d.value->>'trade_date')::date
           )",
    )
    .bind(code)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("adj_factor dropped total: {e}")))?;
    Ok(total.unwrap_or(0))
}

/// The dropped-event total across a set of codes.
///
/// ★ 同 dropped_total，但一次查完整个股票池 —— DataLock 需要的是
///   「这一轮回测涉及的所有标的，一共丢了几个事件」（方案 §8.2）。
///   空股票池 = 全市场，此时按日志表全量统计。
pub async fn dropped_total_in(pool: &PgPool, codes: &[String]) -> AppResult<i64> {
    let total: Option<i64> = if codes.is_empty() {
        sqlx::query_scalar(
            "SELECT COUNT(DISTINCT (l.code || '|' || (d.value->>'trade_date')::date))::bigint
             FROM adj_factor_sync_log l
             CROSS JOIN LATERAL jsonb_array_elements(l.dropped_reasons) AS d(value)
             WHERE d.value->>'trade_date' IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM adj_factor a
                   WHERE a.code = l.code
                     AND a.trade_date = (d.value->>'trade_date')::date
               )",
        )
        .fetch_one(pool)
        .await
    } else {
        sqlx::query_scalar(
            "SELECT COUNT(DISTINCT (l.code || '|' || (d.value->>'trade_date')::date))::bigint
             FROM adj_factor_sync_log l
             CROSS JOIN LATERAL jsonb_array_elements(l.dropped_reasons) AS d(value)
             WHERE l.code = ANY($1)
               AND d.value->>'trade_date' IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM adj_factor a
                   WHERE a.code = l.code
                     AND a.trade_date = (d.value->>'trade_date')::date
               )",
        )
        .bind(codes)
        .fetch_one(pool)
        .await
    }
    .map_err(|e| AppError::Internal(format!("adj_factor dropped total (pool): {e}")))?;
    Ok(total.unwrap_or(0))
}
