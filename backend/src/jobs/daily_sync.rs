//! Daily market data sync.
//!
//! Pulls the market universe, the instrument facts and the daily bars
//! from the upstream and stores them in Postgres so a market-wide scan
//! does not have to call the upstream per symbol.

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::services::data_source::DataSourceResolver;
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
    /// Instrument board classifications written.
    pub boards: usize,
}

/// Refresh the local market data store.
pub async fn sync_once(db: &PgPool, resolver: &DataSourceResolver) -> AppResult<SyncSummary> {
    // Each step resolves its own dataset — the universe, the instrument
    // facts, the daily bars and the boards may come from different
    // sources. Cross-source runs are fine: the join key is the bare
    // ticker, never an upstream symbol format.
    let universe_source = resolver.resolve_required(Dataset::Realtime).await?;
    let quotes = universe_source.universe_quotes().await?;
    let mut names: HashMap<String, String> = HashMap::new();
    // The valuation ratios travel with the quote — they are static.
    let mut ratios: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
    for quote in &quotes {
        let bare = bare_ticker(&quote.code).unwrap_or_default();
        names.insert(bare.clone(), quote.name.clone());
        ratios.insert(bare, (quote.pe_ttm, quote.pb));
    }
    let codes: Vec<String> = names.keys().cloned().collect();

    // Instrument facts — share counts and listing dates.
    //
    // 股本/上市日只有 TickFlow 提供。**它拿不到时不能中止整轮同步** ——
    // 否则默认源不可用(没配 TICKFLOW_BASE_URL)时, 连日K都同步不下去,
    // 策略引擎的本地底座就永远空着。资料缺就缺, 行情先落库。
    let mut profiles: Vec<InstrumentProfile> = Vec::new();
    match resolver.resolve(Dataset::Instruments).await {
        Some(instruments_source) => {
            for chunk in codes.chunks(BATCH_SIZE) {
                let infos = match instruments_source.instruments_batch(chunk).await {
                    Ok(infos) => infos,
                    Err(e) => {
                        tracing::warn!(err = %e, "instrument batch failed — the sync continues");
                        continue;
                    }
                };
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
        }
        None => {
            // 没有源能提供股本/上市日 —— 名称与估值比率仍然来自快照,
            // 照样写进维表(资料不全, 但策略仍能按名称过滤 ST)。
            tracing::warn!("没有数据源能提供标的维表 —— 只写名称与估值比率");
            for code in &codes {
                let name = names.get(code).cloned().unwrap_or_default();
                let (pe_ttm, pb) = ratios.get(code).copied().unwrap_or((None, None));
                profiles.push(InstrumentProfile {
                    code: code.clone(),
                    is_st: crate::services::strategy::filters::is_st_name(&name),
                    name,
                    asset_type: "stock".to_string(),
                    total_shares: None,
                    float_shares: None,
                    pe_ttm,
                    pb,
                });
            }
        }
    }
    let profile_count = data::upsert_profiles(db, &profiles).await?;

    // The 申万 industry board of every instrument. Without it the recap
    // has no 板块主线 — the board is the only place the classification
    // lives, so it is written next to the profiles.
    let board_count = write_boards(db, resolver).await;

    // Daily bars. The batches are persisted one by one: one failed
    // upstream call must not throw away the batches that already
    // succeeded, or the store would freeze on its last good day.
    let mut bar_count = 0u64;
    for chunk in codes.chunks(BATCH_SIZE) {
        let bars_source = resolver.resolve_required(Dataset::DailyBars).await?;
        let rows = match bars_source.daily_bars_batch(chunk, BAR_COUNT).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(err = %e, "daily bars batch failed — the rest of the sync continues");
                continue;
            }
        };
        let bars: Vec<DailyBar> = rows
            .into_iter()
            .filter_map(|row| {
                let trade_date = NaiveDate::parse_from_str(&row.trade_date, "%Y-%m-%d").ok()?;
                Some(DailyBar {
                    code: row.code,
                    trade_date,
                    open: row.open,
                    high: row.high,
                    low: row.low,
                    close: row.close,
                    volume: row.volume,
                    amount: row.amount,
                })
            })
            .collect();
        match data::upsert_daily_bars(db, &bars).await {
            Ok(n) => bar_count += n,
            Err(e) => tracing::warn!(err = %e, "daily bars upsert failed"),
        }
    }

    // The bars changed → the data generation changed. Every cache key,
    // single-flight key and backtest DataLock is built on top of it
    // (方案 §9.1 的 dataset_revision)。
    if bar_count > 0 {
        if let Err(e) = crate::repositories::dataset_revision::bump(
            db,
            crate::repositories::dataset_revision::DAILY_BARS,
            "daily_sync",
        )
        .await
        {
            tracing::warn!(err = %e, "bumping the daily_bars revision failed");
        }
    }

    Ok(SyncSummary {
        instruments: codes.len(),
        profiles: profile_count as usize,
        bars: bar_count as usize,
        boards: board_count as usize,
    })
}

/// Write the 申万 industry board of every instrument.
///
/// The first level (SW1) is the 板块 granularity the recap reports on.
async fn write_boards(db: &sqlx::PgPool, resolver: &DataSourceResolver) -> u64 {
    let Some(source) = resolver.resolve(Dataset::Boards).await else {
        tracing::warn!("没有数据源能提供行业成分能力");
        return 0;
    };
    let boards = match source.board_constituents().await {
        Ok(boards) => boards,
        Err(e) => {
            tracing::warn!(err = %e, "board constituents fetch failed");
            return 0;
        }
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for board in boards.iter().filter(|b| b.level == "SW1") {
        for symbol in &board.symbols {
            let Some(bare) = bare_ticker(symbol) else {
                continue;
            };
            pairs.push((bare, board.name.clone()));
        }
    }
    if pairs.is_empty() {
        return 0;
    }
    match data::upsert_boards(db, &pairs).await {
        Ok(n) => {
            tracing::info!(rows = n, "instrument boards written");
            n
        }
        Err(e) => {
            tracing::warn!(err = %e, "writing the instrument boards failed");
            0
        }
    }
}

/// The bare ticker of any symbol spelling.
///
/// Both the project format (@@SZ002891@@) and the upstream format
/// (@@002891.SZ@@) are accepted.
fn bare_ticker(symbol: &str) -> Option<String> {
    if let Some(code) = crate::models::codes::normalize(symbol) {
        return Some(code.bare);
    }
    let head = symbol.split('.').next().unwrap_or(symbol);
    if head.len() == 6 && head.bytes().all(|b| b.is_ascii_digit()) {
        return Some(head.to_string());
    }
    None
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

/// 指标宽表(`daily_metrics`)有没有内容。
///
/// ★ 它是**派生**的 —— bars 热了不代表 metrics 热了。metrics 空着 ⇒
///   看板的**历史视图**(按日期取数)永远是空的, 用户选哪天都取不到数。
pub async fn metrics_warm(db: &PgPool) -> AppResult<bool> {
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM daily_metrics")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("count daily metrics: {e}")))?;
    Ok(rows > 0)
}

/// Spawn a background sync that keeps the local store fresh.
///
/// The first run fills the store; afterwards the job repeats every
/// [`SYNC_INTERVAL`]. A failed run is logged and retried on the next
/// tick — the upstream is flaky, so a single failure is not fatal.
///
/// `warm` 是**因子列预热**作业的输入（方案 §6.7）—— `None` = 不预热
/// （默认关：预热是加速器，不是功能）。它排在日更管道**之后**：因子是
/// 从原始日 K 派生的，bars 与 metrics 落库了，预热才有意义。
pub fn spawn(
    db: PgPool,
    resolver: std::sync::Arc<DataSourceResolver>,
    warm: Option<crate::jobs::factor_warm::WarmPlan>,
) {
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
                        // ★ bars 热了**不代表** metrics 热了 —— 指标宽表是派生的,
                        //   空着的话看板的历史视图(按日期取数)永远取不到数。
                        //   这里补一次重建, 别让它等下一轮。
                        match metrics_warm(&db).await {
                            Ok(true) => {}
                            Ok(false) => {
                                tracing::info!("the daily metrics table is empty — rebuilding it");
                                match crate::jobs::daily_metrics::rebuild_daily_metrics(&db).await {
                                    Ok(rows) => {
                                        tracing::info!(rows, "daily metrics rebuilt")
                                    }
                                    Err(e) => {
                                        tracing::warn!(err = %e, "daily metrics rebuild failed")
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!(err = %e, "checking the daily metrics table failed")
                            }
                        }
                        tokio::time::sleep(SYNC_INTERVAL).await;
                        continue;
                    }
                    Ok(true) => {}
                    Err(e) => tracing::warn!(err = %e, "checking the market store failed"),
                }
            }
            match sync_once(&db, resolver.as_ref()).await {
                Ok(summary) => tracing::info!(
                    instruments = summary.instruments,
                    profiles = summary.profiles,
                    bars = summary.bars,
                    "market data sync finished"
                ),
                Err(e) => tracing::warn!(err = %e, "market data sync failed"),
            }
            // The metric wide table is derived from the daily bars — it is
            // rebuilt right after them so the recap always sees fresh data.
            match crate::jobs::daily_metrics::rebuild_daily_metrics(&db).await {
                Ok(rows) => tracing::info!(rows, "daily metrics rebuilt"),
                Err(e) => tracing::warn!(err = %e, "daily metrics rebuild failed"),
            }
            // The corporate-action chain is refreshed after the bars: the
            // factors are derived from the raw daily K, so the bars have to
            // be in place first (方案 §13 M1 的 adj 回填)。
            match crate::services::backtest::adj_factor::sync_once(&db, resolver.as_ref()).await {
                Ok(summary) => tracing::info!(
                    codes = summary.codes,
                    events = summary.events,
                    dropped = summary.dropped,
                    "adj factor sync finished"
                ),
                Err(e) => tracing::warn!(err = %e, "adj factor sync failed"),
            }
            // 因子列预热（方案 §6.7）—— 排在日更之后：bars / metrics /
            // 除权链都落库了，预热出来的列才是对的。
            if let Some(plan) = &warm {
                match crate::jobs::factor_warm::run_once(&db, plan).await {
                    Ok(summary) => tracing::info!(
                        factors = summary.factors,
                        columns = summary.columns,
                        rows = summary.rows,
                        "factor cache warmed"
                    ),
                    Err(e) => tracing::warn!(err = %e, "factor warm failed"),
                }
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
        // The project format and the upstream format are both accepted.
        assert_eq!(bare_ticker("SZ300433").as_deref(), Some("300433"));
        assert_eq!(bare_ticker("300433").as_deref(), Some("300433"));
        assert_eq!(bare_ticker("300433.SZ").as_deref(), Some("300433"));
        assert_eq!(bare_ticker("SH600519").as_deref(), Some("600519"));
        assert_eq!(bare_ticker("600519.SH").as_deref(), Some("600519"));
        assert_eq!(bare_ticker("nonsense"), None);
    }
}
