//! Daily market data sync.
//!
//! Pulls the market universe, the instrument facts and the daily bars
//! from the upstream and stores them in Postgres so a market-wide scan
//! does not have to call the upstream per symbol.

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::adapters::tickflow::MarketSource;
use crate::error::{AppError, AppResult};
use crate::services::strategy::data::{self, DailyBar, InstrumentProfile};

/// How many instruments one upstream batch call carries.
const BATCH_SIZE: usize = 100;

/// How many daily bars are kept per instrument.
const BAR_COUNT: u32 = 250;

/// What one sync run changed.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SyncSummary {
    /// Instruments seen in the market universe.
    pub instruments: usize,
    /// Profiles written.
    pub profiles: usize,
    /// Daily bars written.
    pub bars: usize,
}

/// Refresh the local market data store.
pub async fn sync_once(db: &PgPool, market: &dyn MarketSource) -> AppResult<SyncSummary> {
    let quotes = market.universe_quotes().await?;
    let mut names: HashMap<String, String> = HashMap::new();
    // The valuation ratios travel with the quote — they are static.
    let mut ratios: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
    for quote in &quotes {
        let bare = bare_ticker(&quote.code);
        names.insert(bare.clone(), quote.name.clone());
        ratios.insert(bare, (quote.pe_ttm, quote.pb));
    }
    let codes: Vec<String> = names.keys().cloned().collect();

    // Instrument facts — share counts and listing dates.
    let mut profiles: Vec<InstrumentProfile> = Vec::new();
    for chunk in codes.chunks(BATCH_SIZE) {
        let infos = market.instruments_batch(chunk).await?;
        for info in infos {
            let name = if info.name.is_empty() {
                names.get(&info.code).cloned().unwrap_or_default()
            } else {
                info.name.clone()
            };
            let (pe_ttm, pb) = ratios.get(&info.code).copied().unwrap_or((None, None));
            profiles.push(InstrumentProfile {
                code: info.code.clone(),
                is_st: crate::services::strategy::filters::is_st_name(&name),
                name,
                asset_type: info.asset_type,
                total_shares: info.total_shares,
                float_shares: info.float_shares,
                pe_ttm,
                pb,
            });
        }
    }
    let profile_count = data::upsert_profiles(db, &profiles).await?;

    // Daily bars.
    let mut bars: Vec<DailyBar> = Vec::new();
    for chunk in codes.chunks(BATCH_SIZE) {
        let rows = market.daily_bars_batch(chunk, BAR_COUNT).await?;
        for row in rows {
            let Ok(trade_date) = NaiveDate::parse_from_str(&row.trade_date, "%Y-%m-%d") else {
                continue;
            };
            bars.push(DailyBar {
                code: row.code,
                trade_date,
                open: row.open,
                high: row.high,
                low: row.low,
                close: row.close,
                volume: row.volume,
                amount: row.amount,
            });
        }
    }
    let bar_count = data::upsert_daily_bars(db, &bars).await?;

    Ok(SyncSummary {
        instruments: codes.len(),
        profiles: profile_count as usize,
        bars: bar_count as usize,
    })
}

/// The bare ticker of any symbol spelling.
fn bare_ticker(symbol: &str) -> String {
    match crate::models::codes::normalize(symbol) {
        Some(code) => code.bare,
        None => symbol.to_string(),
    }
}

/// Whether the local store still needs a full backfill.
///
/// A warm store is refreshed by the periodic run instead — the first
/// sync of a boot would otherwise pull the whole market again.
pub async fn needs_backfill(db: &PgPool) -> AppResult<bool> {
    let symbols: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT code) FROM daily_bars")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("count daily bars: {e}")))?;
    Ok(symbols < 100)
}

/// Spawn a background sync that keeps the local store fresh.
///
/// The first run fills the store; afterwards the job repeats every
/// [`SYNC_INTERVAL`]. A failed run is logged and retried on the next
/// tick — the upstream is flaky, so a single failure is not fatal.
pub fn spawn(db: PgPool, market: std::sync::Arc<dyn MarketSource>) {
    tokio::spawn(async move {
        // The sampler's first ticks probe the upstream right after boot —
        // the sync waits so the two do not compete for the same route.
        tokio::time::sleep(STARTUP_DELAY).await;
        let mut first_run = true;
        loop {
            if first_run {
                first_run = false;
                match needs_backfill(&db).await {
                    Ok(false) => {
                        tracing::info!("the local market store is warm — skipping the first sync");
                        tokio::time::sleep(SYNC_INTERVAL).await;
                        continue;
                    }
                    Ok(true) => {}
                    Err(e) => tracing::warn!(err = %e, "checking the market store failed"),
                }
            }
            match sync_once(&db, market.as_ref()).await {
                Ok(summary) => tracing::info!(
                    instruments = summary.instruments,
                    profiles = summary.profiles,
                    bars = summary.bars,
                    "market data sync finished"
                ),
                Err(e) => tracing::warn!(err = %e, "market data sync failed"),
            }
            tokio::time::sleep(SYNC_INTERVAL).await;
        }
    });
}

/// How long the sync job waits before it runs again.
const SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4 * 3600);

/// How long the sync job waits after the boot before its first run.
const STARTUP_DELAY: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the local store has any daily bars at all.
pub async fn has_data(db: &PgPool) -> AppResult<bool> {
    data::latest_trade_date(db)
        .await
        .map(|d| d.is_some())
        .map_err(|e: AppError| e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_ticker_strips_the_exchange_prefix() {
        assert_eq!(bare_ticker("SZ300433"), "300433");
        assert_eq!(bare_ticker("300433"), "300433");
    }
}
