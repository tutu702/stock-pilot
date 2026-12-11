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

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::codes::Code;
use crate::models::market::{KlineBar, KlineIndicators, KlineResponse, CST};
use crate::services::data_source::DataSourceResolver;
use crate::services::indicators;

/// 日线周期 id —— **调用方一律用这个常量**, 不要自己写字面量。
///
/// ★ 本项目内部把日线叫 `day`(前端页签也是 `day`)。写成 `daily` 的话,
///   `validate_period` 会判它非法 —— 而且报的是「必填字段缺失」, 跟周期
///   根本不沾边, 排查时完全看不出是哪一环。
pub const PERIOD_DAY: &str = "day";

/// All valid kline periods. Mirrors the frontend's `KlinePeriod` union.
pub const VALID_PERIODS: &[&str] = &["1m", "5m", "15m", "30m", "1h", PERIOD_DAY, "week", "month"];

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
    /// 行情源解析器 —— K 线能力按 Dataset 解析生效源。
    pub resolver: &'a DataSourceResolver,
    pub metrics: Arc<CacheMetrics>,
}

impl<'a> KlineService<'a> {
    /// Build the full kline payload for one (code, period, range). Hits
    /// Redis cache first; on miss, fetches from upstream and computes
    /// indicators. `redis` is `None` in tests / Redis-less dev.
    ///
    /// The cache key and the echoed `code` use the bare ticker; the
    /// upstream call uses the exchange symbol.
    pub async fn compute(
        &self,
        code: &Code,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
        float_shares: Option<f64>,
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

        // 解析生效源 —— 缓存键要带上源名, 否则换源后会命中旧源的缓存。
        let source = self.resolver.resolve_required(Dataset::Kline).await?;
        let cache_key = cache_key(source.name(), &code.bare, period, from, to_date);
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
        let upstream = source.kline(&code.symbol, period, None, None).await?;

        // 3. Restrict to the requested window, then build the response
        //    with the indicators computed over the same bars.
        let bars = filter_by_date(upstream.bars, from, to);
        let indicators = compute_indicators(&bars, float_shares);
        let resp = KlineResponse {
            period: period.to_string(),
            code: code.bare.clone(),
            bars,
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
        Err(AppError::ValidationInvalidPeriod(p.to_string()))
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

fn cache_key(
    provider: &str,
    code: &str,
    period: &str,
    from: Option<&str>,
    to_date: NaiveDate,
) -> String {
    // `v3` — 键里加了 provider 段: 换源后旧源的缓存不能被命中。
    // (v2 的 payload 增加了 RSI / Bollinger / turnover 字段)
    format!(
        "kline:v3:{provider}:{code}:{period}:{}:{to_date}",
        from.unwrap_or("-")
    )
}

/// Keep the bars inside the `YYYY-MM-DD` range. ISO dates compare
/// lexicographically, so a plain string comparison is enough.
fn filter_by_date(bars: Vec<KlineBar>, from: Option<&str>, to: Option<&str>) -> Vec<KlineBar> {
    bars.into_iter()
        .filter(|b| from.map(|f| b.ts.as_str() >= f).unwrap_or(true))
        .filter(|b| to.map(|t| b.ts.as_str() <= t).unwrap_or(true))
        .collect()
}

/// Pure computation — exported (and tested) so the route layer can also
/// compute indicators offline when running with a `disabled()` client.
pub fn compute_indicators(bars: &[KlineBar], float_shares: Option<f64>) -> KlineIndicators {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let highs: Vec<f64> = bars.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = bars.iter().map(|b| b.low).collect();
    let volumes: Vec<f64> = bars.iter().map(|b| b.volume as f64).collect();

    let ma5 = indicators::sma(&closes, 5);
    let ma10 = indicators::sma(&closes, 10);
    let ma20 = indicators::sma(&closes, 20);
    let ma60 = indicators::sma(&closes, 60);
    let (diff, dea, hist) = indicators::macd(&closes, 12, 26, 9);
    let (k, d, j) = indicators::kdj(&highs, &lows, &closes, 9, 3, 3);
    let rsi = indicators::rsi(&closes, 14);
    let (boll_upper, boll_mid, boll_lower) = indicators::boll(&closes, 20, 2.0);
    let vol_ma5 = indicators::sma(&volumes, 5);
    let vol_ma10 = indicators::sma(&volumes, 10);

    // Turnover rate — the volume is reported in 手, the share count in
    // shares, so the volume is scaled by 100 before the percentage.
    let turnover = float_shares
        .filter(|s| *s > 0.0)
        .map(|shares| {
            bars.iter()
                .map(|b| Some(b.volume as f64 * 100.0 / shares * 100.0))
                .collect()
        })
        .unwrap_or_else(|| vec![None; bars.len()]);

    KlineIndicators {
        ma5,
        ma10,
        ma20,
        ma60,
        macd: crate::models::market::MacdSet { diff, dea, hist },
        kdj: crate::models::market::KdjSet { k, d, j },
        rsi,
        boll: crate::models::market::BollSet {
            upper: boll_upper,
            mid: boll_mid,
            lower: boll_lower,
        },
        vol_ma5,
        vol_ma10,
        turnover,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(ts: &str, close: f64) -> KlineBar {
        KlineBar {
            ts: ts.to_string(),
            open: close,
            high: close,
            low: close,
            close,
            volume: 100,
            amount: close * 100.0,
        }
    }
    use crate::adapters::tickflow::{MarketSource, TickflowClient};

    async fn fixture() -> (DataSourceResolver, Arc<CacheMetrics>) {
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClient::disabled());
        let resolver = crate::services::data_source::resolver_for_test(market).await;
        (resolver, Arc::new(CacheMetrics::default()))
    }

    /// The code used by the kline tests — `600519` / `SH600519`.
    fn code() -> Code {
        crate::models::codes::normalize("SH600519").expect("valid code")
    }

    #[test]
    fn date_filter_keeps_only_the_bars_of_the_range() {
        let bars = vec![
            bar("2026-01-05", 10.0),
            bar("2026-02-10", 11.0),
            bar("2026-03-15", 12.0),
        ];
        let filtered = filter_by_date(bars, Some("2026-02-01"), Some("2026-03-01"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].ts, "2026-02-10");
    }

    #[test]
    fn date_filter_without_a_range_keeps_everything() {
        let bars = vec![bar("2026-01-05", 10.0), bar("2026-02-10", 11.0)];
        assert_eq!(filter_by_date(bars, None, None).len(), 2);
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
        let ind = compute_indicators(&[], None);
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
        let ind = compute_indicators(&bars, None);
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
        let (resolver, metrics) = fixture().await;
        let svc = KlineService {
            resolver: &resolver,
            metrics,
        };
        let today = today_date_cst();
        let yesterday = today.pred_opt().unwrap();
        let res = svc
            .compute(
                &code(),
                "1m",
                None,
                Some(&yesterday.to_string()),
                None,
                None,
            )
            .await;
        assert!(matches!(res, Err(AppError::ValidationOutOfRange)));
    }

    #[tokio::test]
    async fn minute_period_today_accepted() {
        let (resolver, metrics) = fixture().await;
        let svc = KlineService {
            resolver: &resolver,
            metrics,
        };
        // Disabled client → the call fails with `DataSourceNotConfigured`
        // (the TickFlow source was never configured). The point of this test
        // is that the **period validation passes** — the failure comes from
        // the upstream, not from the argument check.
        let today = today_date_cst();
        let res = svc
            .compute(&code(), "5m", None, Some(&today.to_string()), None, None)
            .await;
        assert!(matches!(res, Err(AppError::DataSourceNotConfigured(_))));
    }

    #[tokio::test]
    async fn invalid_period_rejected() {
        let (resolver, metrics) = fixture().await;
        let svc = KlineService {
            resolver: &resolver,
            metrics,
        };
        let res = svc.compute(&code(), "2y", None, None, None, None).await;
        // 周期非法要说清楚是**周期**非法 —— 「必填字段缺失」跟它毫无关系,
        // 看到的人根本猜不到是哪一环(见 `AppError::ValidationInvalidPeriod`)。
        assert!(matches!(res, Err(AppError::ValidationInvalidPeriod(p)) if p == "2y"));
    }

    #[tokio::test]
    async fn invalid_date_format_rejected() {
        let (resolver, metrics) = fixture().await;
        let svc = KlineService {
            resolver: &resolver,
            metrics,
        };
        let res = svc
            .compute(&code(), "day", Some("not-a-date"), None, None, None)
            .await;
        assert!(matches!(res, Err(AppError::ValidationRequired)));
    }

    #[tokio::test]
    async fn from_after_to_rejected() {
        let (resolver, metrics) = fixture().await;
        let svc = KlineService {
            resolver: &resolver,
            metrics,
        };
        let res = svc
            .compute(
                &code(),
                "day",
                Some("2026-12-01"),
                Some("2026-11-01"),
                None,
                None,
            )
            .await;
        assert!(matches!(res, Err(AppError::ValidationOutOfRange)));
    }
}
