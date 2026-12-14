//! 日线指标宽表计算。
//!
//! 在日线同步之后运行，把 `daily_bars`（原始行情）加工成 `daily_metrics`
//! （复盘与看板共用的口径）：均线、量比、60 日高低、换手率、涨跌停标记与
//! 连板计数。
//!
//! 涨跌停价**复用** `services::backtest::rules` 的板块规则，不在这里
//! 另写一套 —— 两处口径必须一致（方案 §8.3.1 的「唯一权威」）。
//!
//! ★ 本表同时落**价格**列（`limit_up_price` / `limit_down_price`）——
//!   AKQuant 的涨跌停拦截从 bar 的额外**数值**列读价格，而这里的
//!   `limit_up` / `limit_down` 是**布尔**（「是否触及」）。两列语义不同、
//!   不能混用（方案 §8.3.2）。

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::services::backtest::rules;

/// 计算窗口保留的交易日数量。MA60 与 60 日高低都需要 60 根，多留一些
/// 以覆盖「60 日新低」的定义。
const WINDOW_DAYS: i64 = 90;
/// 每批写入的行数。
const BATCH: usize = 2000;

/// One raw daily bar as loaded from the store.
#[derive(Debug, Clone, Copy)]
struct RawBar {
    date: NaiveDate,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: i64,
    amount: f64,
}

/// One computed metric row.
#[derive(Debug, Clone)]
struct MetricRow {
    code: String,
    trade_date: NaiveDate,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    prev_close: Option<f64>,
    volume: i64,
    amount: f64,
    change_pct: Option<f64>,
    turnover_pct: Option<f64>,
    ma5: Option<f64>,
    ma20: Option<f64>,
    ma60: Option<f64>,
    vol_ratio_5d: Option<f64>,
    high_60d: Option<f64>,
    low_60d: Option<f64>,
    limit_up: bool,
    limit_down: bool,
    /// 涨停**价格**（不是布尔）—— AKQuant 的涨跌停拦截要的是价格。
    limit_up_price: Option<f64>,
    /// 跌停**价格**。
    limit_down_price: Option<f64>,
    broken_limit_up: bool,
    consecutive_limit_ups: i32,
}

/// Mean of the last `n` closes, `None` when there is not enough history.
fn sma(closes: &[f64], n: usize) -> Option<f64> {
    if closes.len() < n || n == 0 {
        return None;
    }
    let slice = &closes[closes.len() - n..];
    Some(slice.iter().sum::<f64>() / n as f64)
}

/// Compute the metric rows of one instrument.
fn compute_for_code(
    code: &str,
    symbol: &str,
    is_st: bool,
    listing_date: Option<NaiveDate>,
    float_shares: Option<f64>,
    bars: &[RawBar],
) -> Vec<MetricRow> {
    let mut out = Vec::with_capacity(bars.len());
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();

    // The first bar on or after the listing day — the new-share window's
    // trading-day index is measured from it. `None` means「上市日不可知」
    // → the window is 0 and the ordinary limit applies (方案 §8.3.1).
    let listing_index =
        listing_date.and_then(|listing| bars.iter().position(|b| b.date >= listing));

    for (i, bar) in bars.iter().enumerate() {
        let prev_close = if i == 0 {
            None
        } else {
            Some(bars[i - 1].close)
        };
        let change_pct = prev_close
            .filter(|p| *p > 0.0)
            .map(|p| (bar.close - p) / p * 100.0);

        let ma5 = sma(&closes[..=i], 5);
        let ma20 = sma(&closes[..=i], 20);
        let ma60 = sma(&closes[..=i], 60);

        // Volume ratio against the mean of the last five sessions.
        let vol_ratio_5d = if i + 1 >= 5 {
            let window = &bars[i + 1 - 5..=i];
            let mean = window.iter().map(|b| b.volume as f64).sum::<f64>() / 5.0;
            if mean > 0.0 {
                Some(bar.volume as f64 / mean)
            } else {
                None
            }
        } else {
            None
        };

        // 60-day high / low.
        let (high_60d, low_60d) = if i + 1 >= 60 {
            let window = &bars[i + 1 - 60..=i];
            (
                Some(window.iter().map(|b| b.high).fold(f64::MIN, f64::max)),
                Some(window.iter().map(|b| b.low).fold(f64::MAX, f64::min)),
            )
        } else {
            (None, None)
        };

        let turnover_pct = float_shares
            .filter(|f| *f > 0.0)
            .map(|f| bar.volume as f64 * 100.0 / f * 100.0);

        // The trading-day index since the listing — the new-share window
        // needs it (0 = the listing day).
        let trading_day_index = listing_index.map(|first| i.saturating_sub(first));
        let ratio = rules::limit_ratio(symbol, is_st, listing_date, bar.date, trading_day_index);
        let limit_up_price = ratio.and_then(|r| rules::limit_up_price(prev_close, r));
        let limit_down_price = ratio.and_then(|r| rules::limit_down_price(prev_close, r));
        // A 0.01 tolerance: the exchange rounds the limit price to the cent.
        let limit_up = limit_up_price
            .map(|p| bar.close >= p - 0.005)
            .unwrap_or(false);
        let limit_down = limit_down_price
            .map(|p| bar.close <= p + 0.005)
            .unwrap_or(false);
        let broken_limit_up = limit_up_price
            .map(|p| bar.high >= p - 0.005 && bar.close < p - 0.005)
            .unwrap_or(false);

        // Consecutive limit-ups — walk back until a non-limit-up bar.
        let mut consecutive = 0i32;
        if limit_up {
            for j in (0..=i).rev() {
                let prev = if j == 0 {
                    None
                } else {
                    Some(bars[j - 1].close)
                };
                let p = rules::limit_up_price(prev, ratio.unwrap_or(0.10));
                match p {
                    Some(p) if bars[j].close >= p - 0.005 => consecutive += 1,
                    _ => break,
                }
            }
        }

        out.push(MetricRow {
            code: code.to_string(),
            trade_date: bar.date,
            open: bar.open,
            high: bar.high,
            low: bar.low,
            close: bar.close,
            prev_close,
            volume: bar.volume,
            amount: bar.amount,
            change_pct,
            turnover_pct,
            ma5,
            ma20,
            ma60,
            vol_ratio_5d,
            high_60d,
            low_60d,
            limit_up,
            limit_down,
            limit_up_price,
            limit_down_price,
            broken_limit_up,
            consecutive_limit_ups: consecutive,
        });
    }
    out
}

/// Recompute the metric wide table from the stored daily bars.
///
/// Returns the number of rows written. Failures are logged by the caller —
/// a failed metrics run must never block the daily sync.
pub async fn rebuild_daily_metrics(db: &PgPool) -> AppResult<u64> {
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(WINDOW_DAYS)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("daily_metrics: load dates: {e}")))?;
    rebuild_window(db, &dates, None).await
}

/// 只重算**指定的几天** —— 按天补齐(`services::market_backfill`)用。
///
/// ★ 窗口照旧往前取 `WINDOW_DAYS` 个交易日(算 MA60 / 60 日高低 /
///   连板都要历史), 但**只写**那几天的行 —— 全量重算是 49 万行,
///   按天补齐只要几千行, 差两个数量级。
///
/// 窗口以**目标日**为界(不是「今天」)—— 补的是哪一天, 就以那一天
/// 结尾往前取窗口, 否则补 2024 年的某一天时窗口全是最近的行情,
/// MA60 会算成另一段历史的。
pub async fn rebuild_daily_metrics_for(db: &PgPool, targets: &[NaiveDate]) -> AppResult<u64> {
    let Some(max_target) = targets.iter().copied().max() else {
        return Ok(0);
    };
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars WHERE trade_date <= $1
         ORDER BY trade_date DESC LIMIT $2",
    )
    .bind(max_target)
    .bind(WINDOW_DAYS)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("daily_metrics: load window dates: {e}")))?;
    rebuild_window(db, &dates, Some(targets)).await
}

/// 指标宽表的重算内核 —— 窗口 + 要写的日子。
///
/// `write_targets = None` ⇒ 写整个窗口(全量重算);
/// `Some(days)` ⇒ 只写那几天(按天补齐)。
async fn rebuild_window(
    db: &PgPool,
    window_dates: &[NaiveDate],
    write_targets: Option<&[NaiveDate]>,
) -> AppResult<u64> {
    let dates = window_dates;
    if dates.is_empty() {
        return Ok(0);
    }

    #[derive(sqlx::FromRow)]
    struct BarRow {
        code: String,
        trade_date: NaiveDate,
        open: Option<f64>,
        high: Option<f64>,
        low: Option<f64>,
        close: Option<f64>,
        volume: Option<i64>,
        amount: Option<f64>,
    }

    let rows: Vec<BarRow> = sqlx::query_as(
        "SELECT code, trade_date, open::float8, high::float8, low::float8,
                close::float8, volume, amount::float8
         FROM daily_bars WHERE trade_date = ANY($1) ORDER BY code, trade_date",
    )
    .bind(dates)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("daily_metrics: load bars: {e}")))?;

    // The static facts needed for the turnover rate and the limit rules.
    #[derive(sqlx::FromRow)]
    struct ProfileRow {
        code: String,
        float_shares: Option<f64>,
        /// ★ ST 判定只认这个标志 —— **不从名称推断**（方案 §8.3.1）。
        is_st: bool,
        /// The listing date — the new-share window is measured from it.
        listing_date: Option<NaiveDate>,
    }
    let profiles: Vec<ProfileRow> = sqlx::query_as(
        "SELECT code, float_shares::float8, is_st, listing_date FROM instrument_profile",
    )
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("daily_metrics: load profiles: {e}")))?;
    let profile_map: HashMap<String, (Option<f64>, bool, Option<NaiveDate>)> = profiles
        .into_iter()
        .map(|p| (p.code, (p.float_shares, p.is_st, p.listing_date)))
        .collect();

    // Group the bars per instrument, preserving the chronological order.
    let mut grouped: HashMap<String, Vec<RawBar>> = HashMap::new();
    for row in rows {
        let Some(close) = row.close else { continue };
        grouped.entry(row.code).or_default().push(RawBar {
            date: row.trade_date,
            open: row.open.unwrap_or(close),
            high: row.high.unwrap_or(close),
            low: row.low.unwrap_or(close),
            close,
            volume: row.volume.unwrap_or(0),
            amount: row.amount.unwrap_or(0.0),
        });
    }

    let mut metrics: Vec<MetricRow> = Vec::new();
    for (code, mut bars) in grouped {
        bars.sort_by_key(|b| b.date);
        let (float_shares, is_st, listing_date) = profile_map
            .get(&code)
            .cloned()
            .unwrap_or((None, false, None));
        let symbol = format!("{}{}", crate::models::codes::exchange_of(&code), code);
        metrics.extend(compute_for_code(
            &code,
            &symbol,
            is_st,
            listing_date,
            float_shares,
            &bars,
        ));
    }

    // 只写要的那几天 —— 全量重算写 49 万行, 按天补齐只写几千行。
    if let Some(targets) = write_targets {
        metrics.retain(|row| targets.contains(&row.trade_date));
    }

    let written = upsert_metrics(db, &metrics).await?;

    // The metric table changed → its data generation changed. The cache
    // keys and the single-flight keys are built on top of it (方案 §9.1)。
    if written > 0 {
        if let Err(e) = crate::repositories::dataset_revision::bump(
            db,
            crate::repositories::dataset_revision::DAILY_METRICS,
            "daily_metrics",
        )
        .await
        {
            tracing::warn!(err = %e, "bumping the daily_metrics revision failed");
        }
    }

    Ok(written)
}

/// Write the metric rows, in batches.
async fn upsert_metrics(db: &PgPool, rows: &[MetricRow]) -> AppResult<u64> {
    let mut written = 0u64;
    for chunk in rows.chunks(BATCH) {
        let codes: Vec<&str> = chunk.iter().map(|r| r.code.as_str()).collect();
        let dates: Vec<NaiveDate> = chunk.iter().map(|r| r.trade_date).collect();
        let opens: Vec<f64> = chunk.iter().map(|r| r.open).collect();
        let highs: Vec<f64> = chunk.iter().map(|r| r.high).collect();
        let lows: Vec<f64> = chunk.iter().map(|r| r.low).collect();
        let closes: Vec<f64> = chunk.iter().map(|r| r.close).collect();
        let prev_closes: Vec<Option<f64>> = chunk.iter().map(|r| r.prev_close).collect();
        let volumes: Vec<i64> = chunk.iter().map(|r| r.volume).collect();
        let amounts: Vec<f64> = chunk.iter().map(|r| r.amount).collect();
        let change_pcts: Vec<Option<f64>> = chunk.iter().map(|r| r.change_pct).collect();
        let turnovers: Vec<Option<f64>> = chunk.iter().map(|r| r.turnover_pct).collect();
        let ma5: Vec<Option<f64>> = chunk.iter().map(|r| r.ma5).collect();
        let ma20: Vec<Option<f64>> = chunk.iter().map(|r| r.ma20).collect();
        let ma60: Vec<Option<f64>> = chunk.iter().map(|r| r.ma60).collect();
        let vol_ratios: Vec<Option<f64>> = chunk.iter().map(|r| r.vol_ratio_5d).collect();
        let highs60: Vec<Option<f64>> = chunk.iter().map(|r| r.high_60d).collect();
        let lows60: Vec<Option<f64>> = chunk.iter().map(|r| r.low_60d).collect();
        let limit_ups: Vec<bool> = chunk.iter().map(|r| r.limit_up).collect();
        let limit_downs: Vec<bool> = chunk.iter().map(|r| r.limit_down).collect();
        let limit_up_prices: Vec<Option<f64>> = chunk.iter().map(|r| r.limit_up_price).collect();
        let limit_down_prices: Vec<Option<f64>> =
            chunk.iter().map(|r| r.limit_down_price).collect();
        let broken: Vec<bool> = chunk.iter().map(|r| r.broken_limit_up).collect();
        let consecutives: Vec<i32> = chunk.iter().map(|r| r.consecutive_limit_ups).collect();

        let affected = sqlx::query(
            "INSERT INTO daily_metrics (
                code, trade_date, open, high, low, close, prev_close, volume, amount,
                change_pct, turnover_pct, ma5, ma20, ma60, vol_ratio_5d,
                high_60d, low_60d, limit_up, limit_down,
                limit_up_price, limit_down_price, broken_limit_up,
                consecutive_limit_ups)
             SELECT * FROM UNNEST(
                $1::varchar[], $2::date[], $3::float8[], $4::float8[], $5::float8[],
                $6::float8[], $7::float8[], $8::bigint[], $9::float8[],
                $10::float8[], $11::float8[], $12::float8[], $13::float8[], $14::float8[],
                $15::float8[], $16::float8[], $17::float8[],
                $18::bool[], $19::bool[],
                $20::float8[], $21::float8[], $22::bool[], $23::int[])
             ON CONFLICT (code, trade_date) DO UPDATE SET
                open = EXCLUDED.open, high = EXCLUDED.high, low = EXCLUDED.low,
                close = EXCLUDED.close, prev_close = EXCLUDED.prev_close,
                volume = EXCLUDED.volume, amount = EXCLUDED.amount,
                change_pct = EXCLUDED.change_pct, turnover_pct = EXCLUDED.turnover_pct,
                ma5 = EXCLUDED.ma5, ma20 = EXCLUDED.ma20, ma60 = EXCLUDED.ma60,
                vol_ratio_5d = EXCLUDED.vol_ratio_5d,
                high_60d = EXCLUDED.high_60d, low_60d = EXCLUDED.low_60d,
                limit_up = EXCLUDED.limit_up, limit_down = EXCLUDED.limit_down,
                limit_up_price = EXCLUDED.limit_up_price,
                limit_down_price = EXCLUDED.limit_down_price,
                broken_limit_up = EXCLUDED.broken_limit_up,
                consecutive_limit_ups = EXCLUDED.consecutive_limit_ups",
        )
        .bind(&codes)
        .bind(&dates)
        .bind(&opens)
        .bind(&highs)
        .bind(&lows)
        .bind(&closes)
        .bind(&prev_closes)
        .bind(&volumes)
        .bind(&amounts)
        .bind(&change_pcts)
        .bind(&turnovers)
        .bind(&ma5)
        .bind(&ma20)
        .bind(&ma60)
        .bind(&vol_ratios)
        .bind(&highs60)
        .bind(&lows60)
        .bind(&limit_ups)
        .bind(&limit_downs)
        .bind(&limit_up_prices)
        .bind(&limit_down_prices)
        .bind(&broken)
        .bind(&consecutives)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("daily_metrics upsert: {e}")))?
        .rows_affected();
        written += affected;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(date: NaiveDate, close: f64, high: f64, low: f64, volume: i64) -> RawBar {
        RawBar {
            date,
            open: close,
            high,
            low,
            close,
            volume,
            amount: close * volume as f64 * 100.0,
        }
    }

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    #[test]
    fn sma_needs_enough_history() {
        let closes = vec![1.0, 2.0, 3.0];
        assert_eq!(sma(&closes, 3), Some(2.0));
        assert_eq!(sma(&closes, 4), None);
        assert_eq!(sma(&[], 1), None);
    }

    #[test]
    fn a_main_board_stock_gets_a_ten_percent_limit() {
        let rows = compute_for_code(
            "600000",
            "SH600000",
            false,
            None,
            None,
            &[
                bar(d(1), 10.0, 10.0, 10.0, 1000),
                bar(d(2), 11.0, 11.0, 11.0, 1000),
            ],
        );
        assert_eq!(rows.len(), 2);
        // 10.00 → 11.00 is exactly +10% → limit up.
        assert!(rows[1].limit_up);
        assert_eq!(rows[1].consecutive_limit_ups, 1);
        assert!(!rows[0].limit_up);
    }

    #[test]
    fn a_broken_board_is_not_a_limit_up() {
        let rows = compute_for_code(
            "600000",
            "SH600000",
            false,
            None,
            None,
            &[
                bar(d(1), 10.0, 10.0, 10.0, 1000),
                // Touched 11.00 but closed at 10.90 → 炸板.
                bar(d(2), 10.9, 11.0, 10.8, 1000),
            ],
        );
        assert!(!rows[1].limit_up);
        assert!(rows[1].broken_limit_up);
    }

    #[test]
    fn consecutive_limit_ups_count_backwards() {
        let rows = compute_for_code(
            "600000",
            "SH600000",
            false,
            None,
            None,
            &[
                bar(d(1), 10.0, 10.0, 10.0, 1000),
                bar(d(2), 11.0, 11.0, 11.0, 1000),
                bar(d(3), 12.1, 12.1, 12.1, 1000),
            ],
        );
        assert_eq!(rows[1].consecutive_limit_ups, 1);
        assert_eq!(rows[2].consecutive_limit_ups, 2);
    }

    #[test]
    fn change_pct_uses_the_previous_close() {
        let rows = compute_for_code(
            "600000",
            "SH600000",
            false,
            None,
            None,
            &[
                bar(d(1), 10.0, 10.0, 10.0, 1000),
                bar(d(2), 10.5, 10.5, 10.5, 1000),
            ],
        );
        assert_eq!(rows[0].change_pct, None);
        let pct = rows[1].change_pct.expect("change pct");
        assert!((pct - 5.0).abs() < 1e-6);
    }

    #[test]
    fn the_turnover_rate_needs_the_free_float() {
        let bars = [bar(d(1), 10.0, 10.0, 10.0, 1000)];
        let without = compute_for_code("600000", "SH600000", false, None, None, &bars);
        assert_eq!(without[0].turnover_pct, None);
        // 1000 手 = 100 000 股; free float 1 000 000 股 → 10%.
        let with = compute_for_code("600000", "SH600000", false, None, Some(1_000_000.0), &bars);
        let turnover = with[0].turnover_pct.expect("turnover");
        assert!((turnover - 10.0).abs() < 1e-6);
    }
}
