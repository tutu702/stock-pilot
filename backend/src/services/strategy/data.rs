//! Market data access for the strategy engine.
//!
//! Daily bars and instrument profiles live in Postgres so a market-wide
//! scan does not have to hit the upstream for every symbol.

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};

use super::factors::Bar;

/// The columns of one instrument profile row.
type ProfileRow = (
    String,
    String,
    String,
    Option<f64>,
    Option<f64>,
    bool,
    Option<f64>,
    Option<f64>,
);

/// The columns of one daily bar row.
type BarRow = (
    String,
    NaiveDate,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<i64>,
    Option<f64>,
);

/// One daily bar of one instrument.
#[derive(Debug, Clone, PartialEq)]
pub struct DailyBar {
    pub code: String,
    pub trade_date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// Volume in lots (100 shares).
    pub volume: i64,
    /// Amount in yuan.
    pub amount: f64,
}

/// The static facts of an instrument.
#[derive(Debug, Clone)]
pub struct InstrumentProfile {
    pub code: String,
    pub name: String,
    pub asset_type: String,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
    pub is_st: bool,
    /// Price / earnings (static, from the last annual report).
    pub pe_ttm: Option<f64>,
    /// Price / book value.
    pub pb: Option<f64>,
}

/// The daily history of one instrument.
#[derive(Debug, Clone, Default)]
pub struct SymbolSeries {
    pub code: String,
    pub bars: Vec<Bar>,
    /// The trade date of every bar, in the same order.
    ///
    /// The bars are ordered by date, and a symbol may be missing some of
    /// them (suspension) — so the dates are kept beside the bars, not
    /// derived from a shared calendar.
    pub dates: Vec<NaiveDate>,
}

/// Everything the engine needs about the market on one trading day.
#[derive(Debug, Clone)]
pub struct MarketData {
    pub as_of: NaiveDate,
    pub profiles: HashMap<String, InstrumentProfile>,
    pub series: HashMap<String, SymbolSeries>,
}

/// Turnover rate in percent, derived from the traded volume and the free
/// float. The upstream reports volume in lots, so it is scaled to shares.
pub fn turnover_pct(volume_lots: f64, float_shares: Option<f64>) -> Option<f64> {
    let shares = float_shares?;
    if shares <= 0.0 {
        return None;
    }
    Some(volume_lots * 100.0 / shares * 100.0)
}

/// The most recent trading day present in the local store.
pub async fn latest_trade_date(db: &PgPool) -> AppResult<Option<NaiveDate>> {
    let date: Option<NaiveDate> = sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_bars")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("latest trade date: {e}")))?;
    Ok(date)
}

/// Load the instrument profiles.
pub async fn load_profiles(db: &PgPool) -> AppResult<HashMap<String, InstrumentProfile>> {
    let rows: Vec<ProfileRow> = sqlx::query_as(
        "SELECT code, name, asset_type, total_shares::float8, float_shares::float8, is_st,
                pe_ttm::float8, pb::float8
         FROM instrument_profile",
    )
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load profiles: {e}")))?;

    Ok(rows
        .into_iter()
        .map(
            |(code, name, asset_type, total_shares, float_shares, is_st, pe_ttm, pb)| {
                (
                    code.clone(),
                    InstrumentProfile {
                        code,
                        name,
                        asset_type,
                        total_shares,
                        float_shares,
                        is_st,
                        pe_ttm,
                        pb,
                    },
                )
            },
        )
        .collect())
}

/// Load the daily history of every instrument over the window that ends at
/// `as_of` and holds `bars` trading days.
pub async fn load_window(
    db: &PgPool,
    as_of: NaiveDate,
    bars: usize,
    asset_types: &[String],
) -> AppResult<MarketData> {
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars WHERE trade_date <= $1
         ORDER BY trade_date DESC LIMIT $2",
    )
    .bind(as_of)
    .bind(bars.max(1) as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load trade dates: {e}")))?;

    let profiles = load_profiles(db).await?;

    let mut series: HashMap<String, SymbolSeries> = HashMap::new();
    if !dates.is_empty() {
        let rows: Vec<BarRow> = sqlx::query_as(
            "SELECT code, trade_date, open::float8, high::float8, low::float8,
                         close::float8, volume, amount::float8
                 FROM daily_bars WHERE trade_date = ANY($1) ORDER BY code, trade_date",
        )
        .bind(&dates)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("load daily bars: {e}")))?;

        for (code, date, open, high, low, close, volume, amount) in rows {
            let Some(close) = close else { continue };
            let entry = series.entry(code.clone()).or_insert_with(|| SymbolSeries {
                code,
                bars: Vec::new(),
                dates: Vec::new(),
            });
            entry.dates.push(date);
            entry.bars.push(Bar {
                open: open.unwrap_or(close),
                high: high.unwrap_or(close),
                low: low.unwrap_or(close),
                close,
                volume: volume.unwrap_or(0) as f64,
                amount: amount.unwrap_or(0.0),
                turnover_pct: None,
            });
        }
    }

    // Keep only the instruments the strategy is allowed to trade.
    if !asset_types.is_empty() {
        series.retain(|code, _| {
            profiles
                .get(code)
                .map(|p| asset_types.iter().any(|a| a == &p.asset_type))
                .unwrap_or(false)
        });
    }

    // Attach the turnover rate derived from the free float.
    for (code, sym) in series.iter_mut() {
        let float_shares = profiles.get(code).and_then(|p| p.float_shares);
        for bar in sym.bars.iter_mut() {
            bar.turnover_pct = turnover_pct(bar.volume, float_shares);
        }
    }

    Ok(MarketData {
        as_of,
        profiles,
        series,
    })
}

/// Insert or update daily bars.
pub async fn upsert_daily_bars(db: &PgPool, bars: &[DailyBar]) -> AppResult<u64> {
    if bars.is_empty() {
        return Ok(0);
    }
    let mut count = 0u64;
    for chunk in bars.chunks(2000) {
        let codes: Vec<&str> = chunk.iter().map(|b| b.code.as_str()).collect();
        let dates: Vec<NaiveDate> = chunk.iter().map(|b| b.trade_date).collect();
        let opens: Vec<f64> = chunk.iter().map(|b| b.open).collect();
        let highs: Vec<f64> = chunk.iter().map(|b| b.high).collect();
        let lows: Vec<f64> = chunk.iter().map(|b| b.low).collect();
        let closes: Vec<f64> = chunk.iter().map(|b| b.close).collect();
        let volumes: Vec<i64> = chunk.iter().map(|b| b.volume).collect();
        let amounts: Vec<f64> = chunk.iter().map(|b| b.amount).collect();

        let affected = sqlx::query(
            "INSERT INTO daily_bars (code, trade_date, open, high, low, close, volume, amount)
             SELECT * FROM UNNEST($1::varchar[], $2::date[], $3::float8[], $4::float8[],
                                  $5::float8[], $6::float8[], $7::bigint[], $8::float8[])
             ON CONFLICT (code, trade_date) DO UPDATE SET
                open = EXCLUDED.open, high = EXCLUDED.high, low = EXCLUDED.low,
                close = EXCLUDED.close, volume = EXCLUDED.volume, amount = EXCLUDED.amount",
        )
        .bind(&codes)
        .bind(&dates)
        .bind(&opens)
        .bind(&highs)
        .bind(&lows)
        .bind(&closes)
        .bind(&volumes)
        .bind(&amounts)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("upsert daily bars: {e}")))?
        .rows_affected();
        count += affected;
    }
    Ok(count)
}

/// Write the industry board of the instruments.
///
/// Only the rows that already exist are touched — the board is a
/// classification of a known instrument, not a new one.
pub async fn upsert_boards(db: &PgPool, boards: &[(String, String)]) -> AppResult<u64> {
    if boards.is_empty() {
        return Ok(0);
    }
    let codes: Vec<String> = boards.iter().map(|(c, _)| c.clone()).collect();
    let names: Vec<String> = boards.iter().map(|(_, b)| b.clone()).collect();
    let affected = sqlx::query(
        "UPDATE instrument_profile p
            SET board = u.board
           FROM UNNEST($1::varchar[], $2::varchar[]) AS u(code, board)
          WHERE p.code = u.code",
    )
    .bind(&codes)
    .bind(&names)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("upsert boards: {e}")))?
    .rows_affected();
    Ok(affected)
}

/// Insert or update instrument profiles.
pub async fn upsert_profiles(db: &PgPool, profiles: &[InstrumentProfile]) -> AppResult<u64> {
    if profiles.is_empty() {
        return Ok(0);
    }
    let mut count = 0u64;
    for chunk in profiles.chunks(2000) {
        let codes: Vec<&str> = chunk.iter().map(|p| p.code.as_str()).collect();
        let names: Vec<&str> = chunk.iter().map(|p| p.name.as_str()).collect();
        let types: Vec<&str> = chunk.iter().map(|p| p.asset_type.as_str()).collect();
        let totals: Vec<Option<f64>> = chunk.iter().map(|p| p.total_shares).collect();
        let floats: Vec<Option<f64>> = chunk.iter().map(|p| p.float_shares).collect();
        let sts: Vec<bool> = chunk.iter().map(|p| p.is_st).collect();
        let pes: Vec<Option<f64>> = chunk.iter().map(|p| p.pe_ttm).collect();
        let pbs: Vec<Option<f64>> = chunk.iter().map(|p| p.pb).collect();

        let affected = sqlx::query(
            "INSERT INTO instrument_profile
                (code, name, asset_type, total_shares, float_shares, is_st, pe_ttm, pb)
             SELECT * FROM UNNEST($1::varchar[], $2::varchar[], $3::varchar[],
                                  $4::float8[], $5::float8[], $6::bool[],
                                  $7::float8[], $8::float8[])
             ON CONFLICT (code) DO UPDATE SET
             -- 空名字**不覆盖**已有的 —— 扶摇的快照不带名称(参考实现同样如此,
             -- 名称由维表关联), 一旦拿空串覆盖, 全市场的股票名会被抹掉。
             name = COALESCE(NULLIF(EXCLUDED.name, ''), instrument_profile.name),
             asset_type = EXCLUDED.asset_type,
                total_shares = EXCLUDED.total_shares, float_shares = EXCLUDED.float_shares,
             -- ST 标记跟着「有效名字」走 —— 名字没拿到时保持原判。
             is_st = CASE WHEN EXCLUDED.name = '' THEN instrument_profile.is_st ELSE EXCLUDED.is_st END,
             pe_ttm = EXCLUDED.pe_ttm, pb = EXCLUDED.pb,
                updated_at = now()",
        )
        .bind(&codes)
        .bind(&names)
        .bind(&types)
        .bind(&totals)
        .bind(&floats)
        .bind(&sts)
        .bind(&pes)
        .bind(&pbs)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("upsert profiles: {e}")))?
        .rows_affected();
        count += affected;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turnover_is_derived_from_the_free_float() {
        // 10 000 lots = 1 000 000 shares on a 10 000 000 share float → 10%.
        let t = turnover_pct(10_000.0, Some(10_000_000.0)).expect("value");
        assert!((t - 10.0).abs() < 1e-6);
    }

    #[test]
    fn turnover_is_unknown_without_a_float() {
        assert!(turnover_pct(10_000.0, None).is_none());
        assert!(turnover_pct(10_000.0, Some(0.0)).is_none());
    }
}
