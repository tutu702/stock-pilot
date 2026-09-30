//! K-line service — Issue #9 (SPEC §4.5).
//!
//! Pipeline:
//!   1. Validate `(code, period, from, to)` and the minute-period rule
//!      (1m/5m only valid for `to == today`).
//!   2. Hit Redis `kline:{code}:{period}:{to_date}` (TTL 1h). Cache hit
//!      short-circuits the upstream + indicator math.
//!   3. On miss, call `MarketSource::kline(...)` and run
//!      `indicators::sma` / `macd` / `kdj` over the bars.
//!   4. Cache the computed response.
//!
//! Cache hit/miss are also written into an atomic counter exposed as
//! `cache_metrics()` — the SPEC §8.2 observability hook.
//!
//! Empty data (suspended stocks, IPO-late) returns HTTP 200 with
//! `{bars: [], indicators: {all-null}}` rather than 404 (Issue #9 AC §5).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDate};
use redis::AsyncCommands;
use tracing::{debug, warn};

use crate::adapters::tickflow::MarketSource;
use crate::error::{AppError, AppResult};
use crate::models::market::{KlineBar, KlineIndicators, KlineResponse, CST};
use crate::services::indicators;

/// All valid kline periods. Mirrors the frontend's `KlinePeriod` union.
const VALID_PERIODS: &[&str] = &["1m", "5m", "15m", "30m", "1h", "day", "week", "month"];

/// Periods that must be intra-day only (Issue #9 AC §3).
const MINUTE_PERIODS: &[&str] = &["1m", "5m", "15m", "30m", "1h"];

/// Redis TTL for cached kline responses (SPEC §8.2).
const CACHE_TTL_SECONDS: u64 = 3600;

/// Observability counters (SPEC §8.2). Stored on the service so tests
/// can snapshot them, and exposed via [`cache_metrics`] for `/metrics`
/// scrape in a future issue.
#[derive(Debug, Default)]
pub struct CacheMetrics {
    pub hits: AtomicU64,
    pub misses: AtomicU64,
}

impl CacheMetrics {
    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }
    pub fn hit_ratio(&self) -> f64 {
        let h = self.hits.load(Ordering::Relaxed) as f64;
        let m = self.misses.load(Ordering::Relaxed) as f64;
        let total = h + m;
        if total == 0.0 {
            0.0
        } else {
            h / total
        }
    }
}

pub struct KlineService<'a> {
    pub market: &'a Arc<dyn MarketSource>,
    pub metrics: Arc<CacheMetrics>,
}

impl<'a> KlineService<'a> {
    /// Build the full kline payload for one (code, period, range). Hits
    /// Redis cache first; on miss, fetches from upstream and computes
    /// indicators. `redis` is `None` in tests / Redis-less dev.
    pub async fn compute(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<KlineResponse> {
        validate_period(period)?;
        let today_cst = today_date_cst();
        let to_date = parse_date_opt(to)?.unwrap_or(today_cst);
        let from_date = match parse_date_opt(from)? {
            Some(d) => d,
            None => default_from(period, today_cst)?,
        };
        if from_date > to_date {
            return Err(AppError::ValidationOutOfRange);
        }
        validate_minute_range(period, to_date, today_cst)?;

        let cache_key = cache_key(code, period, to_date);
        // We split the Redis borrow so both halves (read + write) share
        // a single mutable handle. `ConnectionManager` is cheaply cloneable
        // but cloning inside this hot path would burn an allocation per
        // request, so we hold one borrow across both ops.
        let mut redis = redis;

        // 1. Cache lookup (when Redis is configured).
        if let Some(conn) = redis.as_mut() {
            let cached: redis::RedisResult<Option<String>> = conn.get(&cache_key).await;
            match cached {
                Ok(Some(json)) => match serde_json::from_str::<KlineResponse>(&json) {
                    Ok(resp) => {
                        debug!(key = %cache_key, "kline: cache hit");
                        self.metrics.record_hit();
                        return Ok(resp);
                    }
                    Err(e) => warn!(err = %e, "kline: cache decode failed, refilling"),
                },
                Ok(None) => debug!(key = %cache_key, "kline: cache miss"),
                Err(e) => warn!(err = %e, "kline: redis GET failed, falling through"),
            }
        }
        self.metrics.record_miss();

        // 2. Upstream fetch.
        let upstream = self.market.kline(code, period, None, None).await?;

        // 3. Build the response with computed indicators.
        let indicators = compute_indicators(&upstream.bars);
        let resp = KlineResponse {
            period: period.to_string(),
            code: code.to_string(),
            bars: upstream.bars,
            indicators,
        };

        // 4. Cache the result. Cache failure is non-fatal — the caller
        //    still gets a correct response, we just lose the hit.
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> =
                    conn.set_ex(&cache_key, payload, CACHE_TTL_SECONDS).await;
            }
        }
        Ok(resp)
    }
}

fn validate_period(p: &str) -> AppResult<()> {
    if VALID_PERIODS.contains(&p) {
        Ok(())
    } else {
        Err(AppError::ValidationRequired)
    }
}

fn validate_minute_range(period: &str, to_date: NaiveDate, today: NaiveDate) -> AppResult<()> {
    if MINUTE_PERIODS.contains(&period) && to_date != today {
        // 1m / 5m only make sense for the current trading day.
        return Err(AppError::ValidationOutOfRange);
    }
    Ok(())
}

fn parse_date_opt(s: Option<&str>) -> AppResult<Option<NaiveDate>> {
    match s {
        None => Ok(None),
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| AppError::ValidationRequired),
    }
}

/// SPEC §4.5 default: `to = today`, `from = today − 6 months`. Minute
/// periods default to "today only" (already enforced above).
fn default_from(period: &str, today: NaiveDate) -> AppResult<NaiveDate> {
    use chrono::Duration;
    let months: i64 = if MINUTE_PERIODS.contains(&period) {
        0
    } else {
        6
    };
    today
        .checked_sub_signed(Duration::days(30 * months))
        .ok_or(AppError::ValidationOutOfRange)
}

fn today_date_cst() -> NaiveDate {
    let now: DateTime<FixedOffset> = chrono::Utc::now().with_timezone(&CST);
    now.date_naive()
}

fn cache_key(code: &str, period: &str, to_date: NaiveDate) -> String {
    format!("kline:{code}:{period}:{to_date}")
}

/// Pure computation — exported (and tested) so the route layer can also
/// compute indicators offline when running with a `disabled()` client.
pub fn compute_indicators(bars: &[KlineBar]) -> KlineIndicators {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let highs: Vec<f64> = bars.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = bars.iter().map(|b| b.low).collect();

    let ma5 = indicators::sma(&closes, 5);
    let ma10 = indicators::sma(&closes, 10);
    let ma20 = indicators::sma(&closes, 20);
    let ma60 = indicators::sma(&closes, 60);
    let (diff, dea, hist) = indicators::macd(&closes, 12, 26, 9);
    let (k, d, j) = indicators::kdj(&highs, &lows, &closes, 9, 3, 3);

    KlineIndicators {
        ma5,
        ma10,
        ma20,
        ma60,
        macd: crate::models::market::MacdSet { diff, dea, hist },
        kdj: crate::models::market::KdjSet { k, d, j },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::tickflow::{MarketSource, TickflowClient};

    fn fixture() -> (Arc<dyn MarketSource>, Arc<CacheMetrics>) {
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClient::disabled());
        (market, Arc::new(CacheMetrics::default()))
    }

    #[test]
    fn cache_metrics_hit_ratio_reflects_counts() {
        let m = CacheMetrics::default();
        m.record_hit();
        m.record_hit();
        m.record_hit();
        m.record_miss();
        assert!((m.hit_ratio() - 0.75).abs() < 1e-9);
    }

    #[test]
    fn empty_bars_yield_all_null_indicators() {
        // Suspended / IPO-late case (AC §6).
        let ind = compute_indicators(&[]);
        assert!(ind.ma5.is_empty());
        assert!(ind.ma10.is_empty());
        assert!(ind.ma60.is_empty());
        assert!(ind.macd.diff.is_empty());
        assert!(ind.macd.dea.is_empty());
        assert!(ind.macd.hist.is_empty());
        assert!(ind.kdj.k.is_empty());
    }

    #[test]
    fn determinism_with_known_fixture() {
        // A 30-bar monotonic uptrend — every indicator should produce a
        // result of the expected size; some will still be warm-up. This
        // is the AC §2 "deterministic fixture" reference.
        let bars: Vec<KlineBar> = (0..30)
            .map(|i| KlineBar {
                ts: format!("2026-09-{:02}", i + 1),
                open: 10.0 + i as f64,
                high: 11.0 + i as f64,
                low: 9.5 + i as f64,
                close: 10.5 + i as f64,
                volume: 1000,
                amount: 0.0,
            })
            .collect();
        let ind = compute_indicators(&bars);
        assert_eq!(ind.ma5.len(), 30);
        assert_eq!(ind.ma60.len(), 30);
        // MA60: only 30 bars, period 60 → entire series is warm-up.
        assert!(ind.ma60.iter().all(|v| v.is_none()));
        // MA5: window 5 → first 4 warm-up, then 5..=29 are real.
        assert!(ind.ma5.iter().take(4).all(|v| v.is_none()));
        assert!(ind.ma5[4].is_some());
        // KDJ: needs 9 raw samples + 3 smoothing + 3 d-smoothing; the
        // tail of the series should have real values.
        assert!(ind.kdj.k.last().unwrap().is_some());
        assert!(ind.kdj.d.last().unwrap().is_some());
        // MACD: short series, slow EMA (26) seeds immediately with the
        // first close so diff has values from the start.
        assert!(ind.macd.diff[0].is_some());
    }

    #[tokio::test]
    async fn minute_period_multi_day_rejected() {
        let (market, metrics) = fixture();
        let svc = KlineService {
            market: &market,
            metrics,
        };
        let today = today_date_cst();
        let yesterday = today.pred_opt().unwrap();
        let res = svc
            .compute("SH600519", "1m", None, Some(&yesterday.to_string()), None)
            .await;
        assert!(matches!(res, Err(AppError::ValidationOutOfRange)));
    }

    #[tokio::test]
    async fn minute_period_today_accepted() {
        let (market, metrics) = fixture();
        let svc = KlineService {
            market: &market,
            metrics,
        };
        // Disabled client → upstream returns 502 → the disabled TickFlow
        // client propagates `UpstreamTickflow`. The point of this test is
        // that the period validation passes (not UpstreamTickflow).
        let today = today_date_cst();
        let res = svc
            .compute("SH600519", "5m", None, Some(&today.to_string()), None)
            .await;
        assert!(matches!(res, Err(AppError::UpstreamTickflow)));
    }

    #[tokio::test]
    async fn invalid_period_rejected() {
        let (market, metrics) = fixture();
        let svc = KlineService {
            market: &market,
            metrics,
        };
        let res = svc.compute("SH600519", "2y", None, None, None).await;
        assert!(matches!(res, Err(AppError::ValidationRequired)));
    }

    #[tokio::test]
    async fn invalid_date_format_rejected() {
        let (market, metrics) = fixture();
        let svc = KlineService {
            market: &market,
            metrics,
        };
        let res = svc
            .compute("SH600519", "day", Some("not-a-date"), None, None)
            .await;
        assert!(matches!(res, Err(AppError::ValidationRequired)));
    }

    #[tokio::test]
    async fn from_after_to_rejected() {
        let (market, metrics) = fixture();
        let svc = KlineService {
            market: &market,
            metrics,
        };
        let res = svc
            .compute(
                "SH600519",
                "day",
                Some("2026-12-01"),
                Some("2026-11-01"),
                None,
            )
            .await;
        assert!(matches!(res, Err(AppError::ValidationOutOfRange)));
    }
}
