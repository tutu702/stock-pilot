//! Daily-bar metrics for the watchlist table.
//!
//! Computed from the `day` K-line series of one symbol:
//!
//! | Field          | Meaning                                             |
//! |----------------|-----------------------------------------------------|
//! | `rsi_14`       | Wilder RSI(14) over daily closes                   |
//! | `momentum_60d` | 60-trading-day cumulative return, in percent        |
//! | `volume_ratio` | last bar volume ÷ mean of the previous 5 bars       |
//! | `signals`      | `60日新高` / `60日新低` flags                        |
//!
//! Caching: the computed result of every symbol lives in Redis for
//! [`METRICS_TTL_SECONDS`]. A table refresh therefore costs one Redis
//! MGET plus (only for cold symbols) a bounded number of upstream
//! K-line fetches.

use futures::stream::{StreamExt, TryStreamExt};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::adapters::provider::Dataset;
use crate::models::market::KlineBar;
use crate::services::data_source::DataSourceResolver;
use crate::services::indicators;

/// Signal label — close is the highest of the last 60 daily closes.
pub const SIGNAL_N_DAY_HIGH: &str = "60日新高";
/// Signal label — close is the lowest of the last 60 daily closes.
pub const SIGNAL_N_DAY_LOW: &str = "60日新低";

/// Lookback window (in trading days) for the new-high / new-low signals.
const SIGNAL_WINDOW: usize = 60;
/// Lookback window (in trading days) for the momentum figure.
const MOMENTUM_WINDOW: usize = 60;
/// Number of previous bars averaged into the volume ratio.
const VOLUME_RATIO_WINDOW: usize = 5;
/// RSI period.
const RSI_PERIOD: usize = 14;

/// Minutes in one A-share trading day (09:30–11:30 + 13:00–15:00).
const TRADING_MINUTES_PER_DAY: f64 = 240.0;

/// How long a computed metric stays valid.
///
/// The daily bar of the current session is still forming, so the RSI
/// (and the volume ratio) move with the live price. A long TTL would
/// pin the table to a value from half an hour ago, which no longer
/// matches what any reference platform shows.
const METRICS_TTL_SECONDS: u64 = 300;

/// How many symbols may hit the upstream concurrently on a cold cache.
const UPSTREAM_CONCURRENCY: usize = 8;

/// Per-symbol daily metrics. Every field is optional — a symbol with a
/// short price history yields `None` rather than a misleading zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DailyMetrics {
    pub rsi_14: Option<f64>,
    pub momentum_60d: Option<f64>,
    pub volume_ratio: Option<f64>,
    pub signals: Vec<String>,
}

/// Compute the metrics for one symbol from its daily bars.
///
/// Pure function — no IO — so it is directly unit-testable.
///
/// `live_volume` is the running volume of the current session (from the
/// quote cache). When present it replaces the last bar's volume as the
/// numerator of the volume ratio, and `elapsed_minutes` scales the
/// ratio to the intraday convention
/// `量比 = (今日量 / 已开市分钟) ÷ (5日均量 / 240)`.
pub fn compute(bars: &[KlineBar], live_volume: Option<i64>, elapsed_minutes: u32) -> DailyMetrics {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let n = closes.len();

    // RSI(14) — last value of the Wilder-smoothed series.
    let rsi_14 = if n > RSI_PERIOD {
        indicators::rsi(&closes, RSI_PERIOD)
            .last()
            .copied()
            .flatten()
    } else {
        None
    };

    // 60-day momentum: close now vs. close 60 trading days ago.
    let momentum_60d = if n > MOMENTUM_WINDOW {
        let base = closes[n - 1 - MOMENTUM_WINDOW];
        if base > 0.0 {
            Some((closes[n - 1] / base - 1.0) * 100.0)
        } else {
            None
        }
    } else {
        None
    };

    // Volume ratio: today's volume over the mean of the previous N bars,
    // normalized by the elapsed trading minutes when intraday.
    let volume_ratio = if n > VOLUME_RATIO_WINDOW {
        let prev: &[KlineBar] = &bars[n - 1 - VOLUME_RATIO_WINDOW..n - 1];
        let mean = prev.iter().map(|b| b.volume as f64).sum::<f64>() / prev.len() as f64;
        if mean <= 0.0 {
            None
        } else {
            // The last bar is today's (possibly partial) session.
            let today = live_volume.unwrap_or(bars[n - 1].volume) as f64;
            if elapsed_minutes == 0 {
                // Outside a session — a plain ratio against the daily mean.
                Some(today / mean)
            } else {
                let per_minute_today = today / elapsed_minutes as f64;
                let per_minute_avg = mean / TRADING_MINUTES_PER_DAY as f64;
                Some(per_minute_today / per_minute_avg)
            }
        }
    } else {
        None
    };

    // New-high / new-low flags over the trailing window.
    let mut signals = Vec::new();
    if n >= SIGNAL_WINDOW {
        let window = &closes[n - SIGNAL_WINDOW..];
        let hi = window.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let lo = window.iter().copied().fold(f64::INFINITY, f64::min);
        if closes[n - 1] >= hi {
            signals.push(SIGNAL_N_DAY_HIGH.to_string());
        }
        if closes[n - 1] <= lo {
            signals.push(SIGNAL_N_DAY_LOW.to_string());
        }
    }

    DailyMetrics {
        rsi_14,
        momentum_60d,
        volume_ratio,
        signals,
    }
}

/// Redis key holding the computed metrics of one symbol.
fn metrics_cache_key(code: &str) -> String {
    format!("watchlist:metrics:{code}")
}

/// Minutes elapsed since the A-share session opened (09:30 CST).
///
/// Returns 0 outside the trading window, which makes the volume ratio
/// fall back to a plain "today vs. daily average" comparison.
pub fn elapsed_trading_minutes(now_cst: chrono::DateTime<chrono::FixedOffset>) -> u32 {
    use chrono::Timelike;
    let t = now_cst.hour() * 60 + now_cst.minute();
    let open = 9 * 60 + 30;
    let close = 15 * 60;
    if t < open || t > close {
        return 0;
    }
    // The 11:30–13:00 lunch break does not count.
    let morning = t.saturating_sub(open).min(120);
    let afternoon = t.saturating_sub(13 * 60).min(120);
    (morning + afternoon) as u32
}

/// Fetch the daily bars of one symbol and compute its metrics.
///
/// Returns `None` when the upstream call fails. A failure must not be
/// cached: an empty result would otherwise sit in Redis for the whole
/// TTL and blank out the row even after the upstream recovered.
async fn fetch_and_compute(
    resolver: &DataSourceResolver,
    code: &str,
    live_volume: Option<i64>,
    elapsed_minutes: u32,
) -> Option<DailyMetrics> {
    let source = resolver.resolve(Dataset::Kline).await?;
    match source
        .kline(code, crate::services::kline::PERIOD_DAY, None, None)
        .await
    {
        Ok(resp) => Some(compute(&resp.bars, live_volume, elapsed_minutes)),
        Err(e) => {
            tracing::debug!(code, error = %e, "watchlist metrics: kline fetch failed");
            None
        }
    }
}

/// Load the metrics of many symbols.
///
/// Warm path: one Redis MGET for every code. Cold symbols are fetched
/// from the market source with bounded concurrency and written back to
/// the cache.
///
/// `live_volumes` carries the running volume of the current session per
/// symbol (from the quote cache) so the volume ratio reflects today's
/// partial session rather than the last completed bar.
pub async fn load_many(
    resolver: &DataSourceResolver,
    mut redis: Option<&mut redis::aio::ConnectionManager>,
    codes: &[String],
    live_volumes: &HashMap<String, i64>,
    elapsed_minutes: u32,
) -> HashMap<String, DailyMetrics> {
    if codes.is_empty() {
        return HashMap::new();
    }

    let mut out: HashMap<String, DailyMetrics> = HashMap::with_capacity(codes.len());
    let mut missing: Vec<String> = Vec::new();

    // 1) Warm path — one MGET for all codes.
    if let Some(conn) = redis.as_mut() {
        let keys: Vec<String> = codes.iter().map(|c| metrics_cache_key(c)).collect();
        if let Ok(values) = conn.mget::<_, Vec<Option<String>>>(&keys).await {
            for (code, raw) in codes.iter().zip(values.into_iter()) {
                match raw {
                    Some(json) => match serde_json::from_str::<DailyMetrics>(&json) {
                        Ok(m) => {
                            out.insert(code.clone(), m);
                        }
                        // A corrupt entry is treated as a miss.
                        Err(_) => missing.push(code.clone()),
                    },
                    None => missing.push(code.clone()),
                }
            }
        } else {
            missing.extend(codes.iter().cloned());
        }
    } else {
        missing.extend(codes.iter().cloned());
    }

    if missing.is_empty() {
        return out;
    }

    // 2) Cold path — fetch from upstream with bounded concurrency.
    let fetched: Vec<(String, DailyMetrics)> =
        futures::stream::iter(missing.into_iter().map(|code| {
            let volume = live_volumes.get(&code).copied();
            async move {
                let m = fetch_and_compute(resolver, &code, volume, elapsed_minutes).await;
                (code, m)
            }
        }))
        .buffer_unordered(UPSTREAM_CONCURRENCY)
        .filter_map(|item| async move {
            // A symbol whose upstream call failed is dropped instead of
            // being cached as an empty result.
            item.1.map(|m| (item.0, m))
        })
        .collect()
        .await;

    // 3) Write the fresh results back to the cache.
    if let Some(conn) = redis.as_mut() {
        for (code, m) in &fetched {
            if let Ok(json) = serde_json::to_string(m) {
                let _: redis::RedisResult<()> = conn
                    .set_ex(metrics_cache_key(code), json, METRICS_TTL_SECONDS)
                    .await;
            }
        }
    }

    out.extend(fetched);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn bar(close: f64, volume: i64) -> KlineBar {
        KlineBar {
            ts: "2026-01-01".into(),
            open: close,
            high: close,
            low: close,
            close,
            volume,
            amount: close * volume as f64,
        }
    }

    #[test]
    fn empty_bars_yield_no_metrics() {
        let m = compute(&[], None, 0);
        assert_eq!(m.rsi_14, None);
        assert_eq!(m.momentum_60d, None);
        assert_eq!(m.volume_ratio, None);
        assert!(m.signals.is_empty());
    }

    #[test]
    fn short_history_yields_no_metrics() {
        // 5 bars — below every warm-up threshold (RSI needs 15, momentum
        // 61, the volume ratio 6, the signals 60).
        let bars: Vec<KlineBar> = (1..=5).map(|i| bar(i as f64, 100)).collect();
        let m = compute(&bars, None, 0);
        assert_eq!(m.rsi_14, None);
        assert_eq!(m.momentum_60d, None);
        assert_eq!(m.volume_ratio, None);
        assert!(m.signals.is_empty());
    }

    #[test]
    fn volume_ratio_available_before_rsi() {
        // 10 bars is enough for the volume ratio but not for RSI or the
        // 60-bar momentum.
        let bars: Vec<KlineBar> = (1..=10).map(|i| bar(i as f64, 100)).collect();
        let m = compute(&bars, None, 0);
        assert_eq!(m.rsi_14, None);
        assert_eq!(m.momentum_60d, None);
        assert!(m.volume_ratio.is_some());
    }

    #[test]
    fn uptrend_gives_rsi_100() {
        let bars: Vec<KlineBar> = (1..=80).map(|i| bar(i as f64, 100)).collect();
        let m = compute(&bars, None, 0);
        assert_eq!(m.rsi_14, Some(100.0));
    }

    #[test]
    fn momentum_is_percent_change_over_60_bars() {
        // 61 bars: close 1.0 → 2.0. The 60-bar-ago close is index 0.
        let bars: Vec<KlineBar> = (0..61)
            .map(|i| bar(1.0 + i as f64 * (1.0 / 60.0), 100))
            .collect();
        let m = compute(&bars, None, 0);
        // close[60] = 2.0, close[0] = 1.0 → +100%.
        assert!((m.momentum_60d.unwrap() - 100.0).abs() < 1e-6);
    }

    #[test]
    fn volume_ratio_is_last_over_mean_of_previous_five() {
        let mut bars: Vec<KlineBar> = (0..6).map(|_| bar(10.0, 100)).collect();
        bars[5].volume = 300;
        let m = compute(&bars, None, 0);
        // mean of the 5 previous bars = 100 → 300 / 100 = 3.
        assert!((m.volume_ratio.unwrap() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn volume_ratio_normalizes_by_elapsed_minutes() {
        // Previous 5 bars average 100 lots/day. Today: 120 lots in 60
        // minutes → 2 lots/min vs. the daily average of 100/240 lots/min.
        let bars: Vec<KlineBar> = (0..6).map(|_| bar(10.0, 100)).collect();
        let m = compute(&bars, Some(120), 60);
        let expected = (120.0 / 60.0) / (100.0 / 240.0);
        assert!((m.volume_ratio.unwrap() - expected).abs() < 1e-9);
        // Without the elapsed-time normalization it would be 1.2.
        assert!((expected - 1.2).abs() > 1e-6);
    }

    #[test]
    fn new_high_and_new_low_flags() {
        // Rising series → the last close is the 60-day high.
        let bars: Vec<KlineBar> = (1..=80).map(|i| bar(i as f64, 100)).collect();
        let m = compute(&bars, None, 0);
        assert!(m.signals.contains(&SIGNAL_N_DAY_HIGH.to_string()));
        assert!(!m.signals.contains(&SIGNAL_N_DAY_LOW.to_string()));

        // Falling series → the last close is the 60-day low.
        let bars: Vec<KlineBar> = (1..=80).map(|i| bar((81 - i) as f64, 100)).collect();
        let m = compute(&bars, None, 0);
        assert!(m.signals.contains(&SIGNAL_N_DAY_LOW.to_string()));
        assert!(!m.signals.contains(&SIGNAL_N_DAY_HIGH.to_string()));
    }

    #[test]
    fn flat_series_is_both_high_and_low() {
        let bars: Vec<KlineBar> = (1..=80).map(|_| bar(10.0, 100)).collect();
        let m = compute(&bars, None, 0);
        // A flat close is both the max and the min of its window.
        assert_eq!(m.signals.len(), 2);
    }

    #[test]
    fn elapsed_minutes_counts_only_trading_time() {
        use chrono::TimeZone;
        let cst = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        // 09:30 → 0 minutes elapsed.
        let t = cst.with_ymd_and_hms(2026, 1, 5, 9, 30, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 0);
        // 10:30 → 60 minutes.
        let t = cst.with_ymd_and_hms(2026, 1, 5, 10, 30, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 60);
        // 12:00 → lunch break, still 120 minutes (morning session done).
        let t = cst.with_ymd_and_hms(2026, 1, 5, 12, 0, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 120);
        // 14:00 → 120 morning + 60 afternoon.
        let t = cst.with_ymd_and_hms(2026, 1, 5, 14, 0, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 180);
        // 15:00 → the whole session.
        let t = cst.with_ymd_and_hms(2026, 1, 5, 15, 0, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 240);
        // 08:00 → before the open.
        let t = cst.with_ymd_and_hms(2026, 1, 5, 8, 0, 0).unwrap();
        assert_eq!(elapsed_trading_minutes(t), 0);
    }

    /// An upstream failure must not turn into a cached empty result —
    /// that used to blank the row for the whole cache TTL.
    #[tokio::test]
    async fn a_failed_upstream_call_yields_no_metrics() {
        use crate::adapters::provider::MarketSource;
        use crate::adapters::tickflow::TickflowClient;
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClient::disabled());
        let resolver = crate::services::data_source::resolver_for_test(market.clone()).await;
        let mut redis: Option<&mut redis::aio::ConnectionManager> = None;
        let codes = vec!["SH600519".to_string()];
        let out = load_many(&resolver, redis, &codes, &HashMap::new(), 0).await;
        assert!(
            out.is_empty(),
            "a failed upstream must not produce a metrics entry"
        );
    }
}
