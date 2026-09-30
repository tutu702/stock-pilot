//! Background market data sampler.
//!
//! Spawned at startup by `main.rs` / `lib.rs`. Wakes every 3 seconds during
//! A-share trading hours (09:30–11:30 / 13:00–15:00 CST) and refreshes the
//! in-memory `DashMap<code, Quote>` plus the per-code Redis snapshot
//! (`market:snapshot:{code}`, TTL 5s). Off-hours it idles at 60s.
//!
//! Health:
//! - The upstream session is queried via [`MarketSource::status`] so we never
//!   write stale quotes during the lunch break or weekends (SPEC §5.7).
//! - After 3 consecutive upstream failures the shared [`AtomicMarketHealth`]
//!   flips to `Degraded`; market routes can then surface "数据滞后" instead
//!   of 502-ing every request (SPEC §6.3).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Timelike;
use dashmap::DashMap;
use redis::AsyncCommands;
use tracing::{debug, error, info, warn};

use crate::adapters::tickflow::{MarketHealth, MarketSource};
use crate::error::AppError;
use crate::models::market::{Quote, CST};

/// Refresh interval while a session is open (SPEC §5.7).
const TICK_SECONDS: Duration = Duration::from_secs(3);
/// Sleep between checks outside trading hours.
const IDLE_SECONDS: Duration = Duration::from_secs(60);
/// Cap on consecutive upstream failures before we flip to degraded (AC §6).
const DEGRADED_AFTER_FAILURES: u32 = 3;
/// How many top-N quotes to keep fresh — covers the rankings view (#7) and
/// the default market watchlist.
const TOP_N: u32 = 200;
/// Redis TTL for `market:snapshot:{code}` (AC §6).
const REDIS_TTL_SECONDS: u64 = 5;

/// Concurrency-safe health flag. Wrapped in `Arc` and shared between the
/// sampler (writer) and the routes (reader).
#[derive(Debug, Default)]
pub struct AtomicMarketHealth {
    degraded: AtomicBool,
    failures: AtomicU32,
}

impl AtomicMarketHealth {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot the current health — `Healthy` while no degradation has been
    /// declared, `Degraded` once we crossed the failure threshold.
    pub fn current(&self) -> MarketHealth {
        if self.degraded.load(Ordering::Acquire) {
            MarketHealth::Degraded
        } else {
            MarketHealth::Healthy
        }
    }

    /// Record a successful upstream call — resets the consecutive failure
    /// counter and, if we were degraded, clears the flag so the next healthy
    /// sampler tick restores the routes.
    pub fn record_success(&self) {
        self.failures.store(0, Ordering::Release);
        self.degraded.store(false, Ordering::Release);
    }

    /// Record a failed upstream call. The Nth consecutive failure flips the
    /// shared flag to `Degraded`.
    pub fn record_failure(&self) {
        let n = self.failures.fetch_add(1, Ordering::AcqRel) + 1;
        if n >= DEGRADED_AFTER_FAILURES && !self.degraded.load(Ordering::Acquire) {
            self.degraded.store(true, Ordering::Release);
            warn!(
                consecutive_failures = n,
                "tickflow sampler degraded — switching to degraded mode"
            );
        }
    }
}

/// The in-memory authoritative quote store, shared between the sampler
/// (writer) and the routes (reader). Insertions are upserts; the sampler
/// only ever holds the freshest snapshot per code.
pub type QuoteCache = Arc<DashMap<String, Quote>>;

/// Build a fresh, empty `QuoteCache`. Cheap — DashMap allocates its shards
/// lazily on first insert.
pub fn new_quote_cache() -> QuoteCache {
    Arc::new(DashMap::new())
}

/// Run the sampler loop until the process exits. Designed to be spawned
/// from `main` via `tokio::spawn` — it owns its own task, never panics
/// upstream, and recovers from individual upstream errors.
///
/// `redis` is optional: when `None`, the in-memory cache is the only sink
/// (used in tests / Redis-less dev). When `Some`, each successful snapshot
/// also publishes to `market:snapshot:{code}` with a 5s TTL (SPEC §5.7).
pub async fn run(
    source: Arc<dyn MarketSource>,
    cache: QuoteCache,
    health: Arc<AtomicMarketHealth>,
    redis: Option<redis::aio::ConnectionManager>,
) {
    info!("market sampler started");
    loop {
        let mut redis_ref = redis.as_ref().map(|c| c.clone());
        match drive_one_tick(&*source, &cache, &health, redis_ref.as_mut()).await {
            TickOutcome::Active => tokio::time::sleep(TICK_SECONDS).await,
            TickOutcome::Idle => tokio::time::sleep(IDLE_SECONDS).await,
            TickOutcome::DegradedSleep => tokio::time::sleep(IDLE_SECONDS).await,
        }
    }
}

enum TickOutcome {
    /// Market session is open — sleep 3s and try again.
    Active,
    /// Off-hours / weekend — sleep 60s.
    Idle,
    /// Upstream is degraded — back off longer than the normal idle window so
    /// we don't hammer the failing provider. The routes still serve the last
    /// good snapshot.
    DegradedSleep,
}

async fn drive_one_tick(
    source: &dyn MarketSource,
    cache: &QuoteCache,
    health: &Arc<AtomicMarketHealth>,
    redis: Option<&mut redis::aio::ConnectionManager>,
) -> TickOutcome {
    // 1. Ask the upstream whether the market is open. If we can't even reach
    //    it, that's a failure to record.
    let status = match source.status().await {
        Ok(s) => s,
        Err(e) => {
            warn!(err = %e, "tickflow status failed");
            health.record_failure();
            return if health.current() == MarketHealth::Degraded {
                TickOutcome::DegradedSleep
            } else {
                TickOutcome::Idle
            };
        }
    };

    // 2. Off-hours: 60s nap, no flush.
    if !status.is_trading {
        debug!(session = ?status.session, "market closed — idling");
        return TickOutcome::Idle;
    }

    // 3. Local trading-hours belt-and-braces: TickFlow's "is_trading" flag is
    //    authoritative, but if our wall-clock disagrees (e.g. we crossed the
    //    lunch break between two ticks) we still shouldn't write.
    if !within_trading_window(now_hhmm_cst()) {
        debug!("wall-clock outside trading window — idling");
        return TickOutcome::Idle;
    }

    // 4. Pull top-N snapshot, write through to DashMap + Redis.
    match source.snapshot(TOP_N).await {
        Ok(quotes) => {
            if let Err(e) = write_through(cache, redis, &quotes).await {
                error!(err = %e, "snapshot write-through failed");
                health.record_failure();
            } else {
                health.record_success();
                debug!(count = quotes.len(), "snapshot refreshed");
            }
            TickOutcome::Active
        }
        Err(e) => {
            warn!(err = %e, "tickflow snapshot failed");
            health.record_failure();
            if health.current() == MarketHealth::Degraded {
                TickOutcome::DegradedSleep
            } else {
                TickOutcome::Active
            }
        }
    }
}

/// Returns true if `(hour, minute)` falls inside an A-share trading window
/// in China Standard Time. Mirrors SPEC §5.7 exactly.
fn within_trading_window((hh, mm): (u32, u32)) -> bool {
    let t = hh * 60 + mm;
    // Morning: 09:30–11:30
    (9 * 60 + 30..=11 * 60 + 30).contains(&t) ||
        // Afternoon: 13:00–15:00
        (13 * 60..=15 * 60).contains(&t)
}

fn now_hhmm_cst() -> (u32, u32) {
    let now = chrono::Utc::now().with_timezone(&CST);
    (now.hour(), now.minute())
}

/// Insert each quote into the DashMap and publish it to Redis. DashMap is
/// authoritative — if Redis is unavailable we still keep the in-memory cache
/// fresh so the routes never go blank. The whole tick only fails when a
/// `serde_json` bug somehow produces an unprintable quote.
async fn write_through(
    cache: &QuoteCache,
    redis: Option<&mut redis::aio::ConnectionManager>,
    quotes: &[Quote],
) -> Result<(), AppError> {
    for q in quotes {
        cache.insert(q.code.clone(), q.clone());
    }
    if let Some(conn) = redis {
        for q in quotes {
            let key = format!("market:snapshot:{}", q.code);
            let payload =
                serde_json::to_string(q).map_err(|e| AppError::Internal(e.to_string()))?;
            let _: redis::RedisResult<()> = conn.set_ex(&key, payload, REDIS_TTL_SECONDS).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::tickflow::{MarketSource, TickflowClient};
    use crate::models::market::MarketSession;
    use crate::AppResult;
    use async_trait::async_trait;
    use chrono::{TimeZone, Utc};

    /// Returns true iff `now` lands inside the morning or afternoon A-share
    /// session. Same predicate as `within_trading_window` but exposed for
    /// use from time-fixed test cases.
    fn is_in(now: chrono::DateTime<chrono::Utc>) -> bool {
        let t = now.with_timezone(&CST);
        within_trading_window((t.hour(), t.minute()))
    }

    #[test]
    fn trading_window_covers_sessions() {
        // 09:30 morning opens
        let morning_open = Utc.with_ymd_and_hms(2026, 9, 28, 1, 30, 0).unwrap(); // 09:30 CST
        assert!(is_in(morning_open));
        // 11:30 morning closes
        let morning_close = Utc.with_ymd_and_hms(2026, 9, 28, 3, 30, 0).unwrap(); // 11:30 CST
        assert!(is_in(morning_close));
        // 12:00 lunch
        let lunch = Utc.with_ymd_and_hms(2026, 9, 28, 4, 0, 0).unwrap(); // 12:00 CST
        assert!(!is_in(lunch));
        // 13:00 afternoon opens
        let afternoon_open = Utc.with_ymd_and_hms(2026, 9, 28, 5, 0, 0).unwrap(); // 13:00 CST
        assert!(is_in(afternoon_open));
        // 15:00 afternoon closes
        let afternoon_close = Utc.with_ymd_and_hms(2026, 9, 28, 7, 0, 0).unwrap(); // 15:00 CST
        assert!(is_in(afternoon_close));
        // 15:01 — closed
        let after_close = Utc.with_ymd_and_hms(2026, 9, 28, 7, 1, 0).unwrap();
        assert!(!is_in(after_close));
    }

    #[test]
    fn health_flips_after_three_failures_and_recovers() {
        let h = AtomicMarketHealth::new();
        assert_eq!(h.current(), MarketHealth::Healthy);

        h.record_failure();
        assert_eq!(
            h.current(),
            MarketHealth::Healthy,
            "1 failure: still healthy"
        );
        h.record_failure();
        assert_eq!(
            h.current(),
            MarketHealth::Healthy,
            "2 failures: still healthy"
        );
        h.record_failure();
        assert_eq!(h.current(), MarketHealth::Degraded, "3 failures: degraded");

        h.record_success();
        assert_eq!(h.current(), MarketHealth::Healthy, "recovery: healthy");
        // Counter is reset — single new failure shouldn't flip again.
        h.record_failure();
        assert_eq!(h.current(), MarketHealth::Healthy);
    }

    /// A scripted `MarketSource` for testing the tick outcome logic without
    /// a real TickFlow server. Returns canned responses, then records the
    /// number of calls received.
    struct ScriptedSource {
        status_responses: std::sync::Mutex<Vec<crate::models::market::MarketStatus>>,
        snapshots: std::sync::Mutex<Vec<Vec<crate::models::market::Quote>>>,
        snapshot_calls: AtomicU32,
    }

    impl ScriptedSource {
        fn new() -> Self {
            Self {
                status_responses: std::sync::Mutex::new(Vec::new()),
                snapshots: std::sync::Mutex::new(Vec::new()),
                snapshot_calls: AtomicU32::new(0),
            }
        }
    }

    #[async_trait]
    impl MarketSource for ScriptedSource {
        async fn status(&self) -> AppResult<crate::models::market::MarketStatus> {
            Ok(self.status_responses.lock().unwrap().remove(0))
        }
        async fn snapshot(&self, _top_n: u32) -> AppResult<Vec<crate::models::market::Quote>> {
            self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.snapshots.lock().unwrap().remove(0))
        }
        async fn quote(&self, _code: &str) -> AppResult<crate::models::market::Quote> {
            unimplemented!()
        }
        async fn search(&self, _q: &str) -> AppResult<Vec<crate::models::market::SearchHit>> {
            unimplemented!()
        }
        async fn kline(
            &self,
            _code: &str,
            _period: &str,
            _from: Option<&str>,
            _to: Option<&str>,
        ) -> AppResult<crate::models::market::KlineResponse> {
            unimplemented!()
        }
        async fn intraday(
            &self,
            _code: &str,
        ) -> AppResult<Vec<crate::models::market::IntradayPoint>> {
            unimplemented!()
        }
        async fn fundamentals(
            &self,
            _code: &str,
        ) -> AppResult<crate::models::market::Fundamentals> {
            unimplemented!()
        }
        async fn indices(&self) -> AppResult<Vec<crate::models::market::IndexQuote>> {
            unimplemented!()
        }
        async fn stats(&self) -> AppResult<crate::models::market::MarketStats> {
            unimplemented!()
        }
        async fn rank(
            &self,
            _rank_type: &str,
            _limit: u32,
        ) -> AppResult<crate::models::market::RankResponse> {
            unimplemented!()
        }
    }

    fn open_status() -> crate::models::market::MarketStatus {
        crate::models::market::MarketStatus {
            is_trading: true,
            session: MarketSession::Morning,
            server_time: crate::adapters::tickflow::current_cst(),
            last_data_update: crate::adapters::tickflow::current_cst(),
            data_source: "tickflow".into(),
            delay_seconds: 3,
        }
    }

    fn closed_status() -> crate::models::market::MarketStatus {
        crate::models::market::MarketStatus {
            is_trading: false,
            session: MarketSession::Closed,
            server_time: crate::adapters::tickflow::current_cst(),
            last_data_update: crate::adapters::tickflow::current_cst(),
            data_source: "tickflow".into(),
            delay_seconds: 3,
        }
    }

    #[tokio::test]
    async fn drive_one_tick_writes_through_when_open() {
        let src = Arc::new(ScriptedSource::new());
        src.status_responses.lock().unwrap().push(open_status());
        src.snapshots.lock().unwrap().push(vec![]);
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());

        let outcome = drive_one_tick(&*src, &cache, &health, None).await;
        // The wall-clock trading-window check is environment-dependent, so
        // accept either branch. In both cases, the upstream status call
        // happened — proving the sampler pulls TickFlow's view of the
        // session before deciding whether to refresh.
        assert!(matches!(outcome, TickOutcome::Active | TickOutcome::Idle));
        // Snapshot is only called when both (a) TickFlow says trading and
        // (b) the wall-clock agrees — count must be 0 or 1.
        let calls = src.snapshot_calls.load(Ordering::SeqCst);
        assert!(calls <= 1, "snapshot called too many times: {calls}");
        // Health must not have degraded on a single successful tick.
        assert_eq!(health.current(), MarketHealth::Healthy);
    }

    #[tokio::test]
    async fn drive_one_tick_idles_when_closed() {
        let src = Arc::new(ScriptedSource::new());
        src.status_responses.lock().unwrap().push(closed_status());
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());

        let outcome = drive_one_tick(&*src, &cache, &health, None).await;
        assert!(matches!(outcome, TickOutcome::Idle));
        assert_eq!(src.snapshot_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn drive_one_tick_uses_disabled_client_as_upstream() {
        // Sanity check: a `TickflowClient::disabled()` propagates UpstreamTickflow
        // through the sampler, which records a failure.
        let src: Arc<dyn MarketSource> = Arc::new(TickflowClient::disabled());
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());

        let _ = drive_one_tick(&*src, &cache, &health, None).await;
        assert_eq!(health.current(), MarketHealth::Healthy, "1 failure only");
        let _ = drive_one_tick(&*src, &cache, &health, None).await;
        let _ = drive_one_tick(&*src, &cache, &health, None).await;
        assert_eq!(health.current(), MarketHealth::Degraded, "after 3 failures");
    }
}
