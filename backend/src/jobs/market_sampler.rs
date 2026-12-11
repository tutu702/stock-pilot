//! 后台行情数据采样器。
//!
//! 启动时由 `main.rs` / `lib.rs` 拉起。A 股交易时段(09:30–11:30 /
//! 13:00–15:00 CST)每 3 秒唤醒一次,刷新内存 `DashMap<code, Quote>`
//! 以及每 code 的 Redis 快照(`market:snapshot:{code}`,TTL 5s)。
//! 非交易时段退避到 60s。
//!
//! 健康:
//! - 通过 [`MarketSource::status`] 查询上游交易状态,避免午休或周末
//!   写入陈旧报价。
//! - 连续 3 次上游失败后,共享 [`AtomicMarketHealth`] 翻为 `Degraded`;
//!   market 路由据此显示"数据滞后",避免每次请求都 502。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Timelike;
use dashmap::DashMap;
use redis::AsyncCommands;
use tracing::{debug, error, info, warn};

use crate::adapters::provider::Dataset;
use crate::adapters::tickflow::MarketHealth;
use crate::error::AppError;
use crate::models::market::{Quote, CST};
use crate::services::data_source::DataSourceResolver;

/// Refresh interval while a session is open.
///
/// 行情实时性要求不高 —— 统一 4 次/分钟(15s)。
const TICK_SECONDS: Duration = Duration::from_secs(15);
/// Sleep between checks outside trading hours.
const IDLE_SECONDS: Duration = Duration::from_secs(60);
/// Cap on consecutive upstream failures before we flip to degraded.
const DEGRADED_AFTER_FAILURES: u32 = 3;
/// How many top-N quotes to keep fresh — covers the rankings view and
/// the default market watchlist.
const TOP_N: u32 = 200;
/// Redis TTL for `market:snapshot:{code}`.
///
/// 必须覆盖采样周期(15s) —— 否则下一轮之前键就过期,
/// WS / 个股页 / 自选列会读到空值。
const REDIS_TTL_SECONDS: u64 = 20;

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

/// 「有人在看」的代码登记处 —— 采样器每轮额外刷新它们并推进实时总线。
///
/// ★ 采样器的全市场快照只覆盖 TOP_N(按涨跌幅排序) —— 自选股、冷门票
///   都不在里面。而个股分析页**已经不再轮询**个股详情接口了, 报价只能
///   靠 SSE 推送 ⇒ 这些票必须由采样器额外补上, 否则页面上的价格会冻住
///   (点位提醒也就再也不会触发)。
///
/// 用**过期时间**而不是计数: 用户可能一直开着页面, 所以每次访问都续期;
/// 关掉页面之后最多再刷新 HOT_TTL 就停。
pub type HotCodes = Arc<DashMap<String, Instant>>;

/// 一只票被「看见」之后, 采样器继续刷新它多久。
const HOT_TTL: Duration = Duration::from_secs(600);

/// 新建一个「有人在看」的登记表。
pub fn new_hot_codes() -> HotCodes {
    Arc::new(DashMap::new())
}

/// 登记「有人在看这只票」—— 顺便续期。
pub fn track_hot(hot: &HotCodes, code: &str) {
    let code = code.trim();
    if code.is_empty() {
        return;
    }
    hot.insert(code.to_string(), Instant::now() + HOT_TTL);
}

/// 当前有效的代码(顺手把过期的清掉)。
fn active_hot_codes(hot: &HotCodes) -> Vec<String> {
    let now = Instant::now();
    hot.retain(|_, until| *until > now);
    hot.iter().map(|e| e.key().clone()).collect()
}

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
/// also publishes to `market:snapshot:{code}` with a 5s TTL.
pub async fn run(
    resolver: Arc<DataSourceResolver>,
    cache: QuoteCache,
    health: Arc<AtomicMarketHealth>,
    redis: Option<redis::aio::ConnectionManager>,
    bus: crate::routes::ws::MarketBroadcaster,
    hot: HotCodes,
) {
    info!("market sampler started");
    loop {
        let mut redis_ref = redis.clone();
        match drive_one_tick(&resolver, &cache, &health, redis_ref.as_mut(), &bus, &hot).await {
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
    resolver: &DataSourceResolver,
    cache: &QuoteCache,
    health: &Arc<AtomicMarketHealth>,
    mut redis: Option<&mut redis::aio::ConnectionManager>,
    bus: &crate::routes::ws::MarketBroadcaster,
    hot: &HotCodes,
) -> TickOutcome {
    // 0. Resolve the source that serves the realtime dataset. The routing
    //    table can change at runtime, so this runs every tick.
    let Some(source) = resolver.resolve(Dataset::Realtime).await else {
        warn!("没有数据源能提供实时行情能力");
        health.record_failure();
        return TickOutcome::DegradedSleep;
    };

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
    //
    // 这一轮覆盖到的代码 —— 热点票里已经在快照里的不用再回源。
    let mut snap_codes: std::collections::HashSet<String> = std::collections::HashSet::new();
    let outcome = match source.snapshot(TOP_N).await {
        Ok(quotes) => {
            // 先比出「**真变了的**」那些 —— 必须在写缓存之前比, 否则比的是新值。
            //
            // ★ 每 tick 把 TOP_N(200) 条全推一遍 = 每分钟 800 条 SSE 事件;
            //   前端每条事件都会触发一次自选表刷新 —— 那是请求风暴, 还会把
            //   60 次/分钟的限流打爆(连带个股详情都拿不到数据)。
            let changed: Vec<&Quote> = quotes.iter().filter(|q| quote_changed(cache, q)).collect();
            snap_codes = quotes.iter().map(|q| q.code.clone()).collect();
            if let Err(e) = write_through(cache, redis.as_deref_mut(), &quotes).await {
                error!(err = %e, "snapshot write-through failed");
                health.record_failure();
            } else {
                health.record_success();
                debug!(count = quotes.len(), "snapshot refreshed");
                // 5. 推给实时通道(SSE / WS)—— **只推变了的那些**。
                //    总线满了就丢 —— 推送不能拖慢采样。
                debug!(
                    changed = changed.len(),
                    "quotes changed since the last tick"
                );
                for q in changed {
                    let Ok(data) = serde_json::to_value(q) else {
                        continue;
                    };
                    bus.send(crate::routes::ws::MarketEvent::Quote {
                        code: q.code.clone(),
                        data,
                    });
                }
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
    };

    // 5. 额外刷新「有人在看」的票 —— 它们多半不在 TOP_N 里(快照按涨跌幅
    //    排序, 冷门票进不去), 而前端个股分析页不再轮询个股详情接口 ⇒
    //    它们的报价只能靠这里补上并推进总线, 否则页面上的价格会冻住。
    refresh_hot_quotes(source.as_ref(), cache, redis, bus, hot, &snap_codes).await;

    outcome
}

/// 额外刷新「有人在看」的票, 并把变了的推进实时总线。
///
/// ★ 这些票不在 TOP_N 快照里, 前端又不再轮询 ⇒ 不刷就没有实时价。
///   走 quotes_batch(上游一次批量), 别一只一只回源。
async fn refresh_hot_quotes(
    source: &dyn crate::adapters::provider::MarketSource,
    cache: &QuoteCache,
    redis: Option<&mut redis::aio::ConnectionManager>,
    bus: &crate::routes::ws::MarketBroadcaster,
    hot: &HotCodes,
    snap_codes: &std::collections::HashSet<String>,
) {
    let codes = active_hot_codes(hot);
    if codes.is_empty() {
        return;
    }
    let symbols: Vec<String> = codes
        .iter()
        .filter_map(|c| crate::models::codes::normalize(c))
        .map(|c| c.symbol)
        // 本轮快照已经刷过的 —— 不用再回源。
        .filter(|s| !snap_codes.contains(s))
        .collect();
    if symbols.is_empty() {
        return;
    }
    let quotes = match source.quotes_batch(&symbols).await {
        Ok(q) => q,
        Err(e) => {
            warn!(err = %e, count = symbols.len(), "热点票批量报价失败 —— 本轮不刷新");
            return;
        }
    };
    if quotes.is_empty() {
        return;
    }
    let changed: Vec<&Quote> = quotes.iter().filter(|q| quote_changed(cache, q)).collect();
    if let Err(e) = write_through(cache, redis, &quotes).await {
        warn!(err = %e, "热点票写缓存失败");
        return;
    }
    for q in changed {
        let Ok(data) = serde_json::to_value(q) else {
            continue;
        };
        bus.send(crate::routes::ws::MarketEvent::Quote {
            code: q.code.clone(),
            data,
        });
    }
}

/// 这只票跟缓存里的上一轮比, 变了吗?
///
/// 缓存里没有(这一轮才进榜)⇒ 当作变了 —— 新进榜的票前端还没见过。
fn quote_changed(cache: &QuoteCache, next: &Quote) -> bool {
    match cache.get(&next.code) {
        Some(prev) => prev.price != next.price || prev.volume != next.volume,
        None => true,
    }
}

/// Returns true if `(hour, minute)` falls inside an A-share trading window
/// in China Standard Time.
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
    fn only_the_changed_quotes_are_pushed_to_the_stream() {
        // 每 tick 把 TOP_N 条全推一遍 = 每分钟 800 条事件, 前端每条都触发
        // 一次自选表刷新 —— 那是请求风暴。所以只推「变了的」。
        let cache = new_quote_cache();
        let base = crate::models::market::Quote {
            code: "SZ300285".into(),
            name: String::new(),
            price: 35.0,
            change: 0.0,
            change_pct: 0.0,
            open: 35.0,
            prev_close: 35.0,
            high: 35.0,
            low: 35.0,
            volume: 100,
            amount: 3_500.0,
            turnover_pct: None,
            pe_ttm: None,
            pb: None,
            timestamp: Utc
                .with_ymd_and_hms(2026, 9, 28, 1, 30, 0)
                .unwrap()
                .with_timezone(&CST),
        };

        // 缓存里没有 —— 新进榜的票, 算「变了」。
        assert!(quote_changed(&cache, &base));

        cache.insert(base.code.clone(), base.clone());
        // 价格与成交量都没动 —— 不推。
        assert!(!quote_changed(&cache, &base));

        // 价格动了 —— 推。
        let mut moved = base.clone();
        moved.price = 35.1;
        assert!(quote_changed(&cache, &moved));

        // 只有成交量动了(价格没动)—— 也推(有成交就是有变化)。
        let mut traded = base.clone();
        traded.volume = 200;
        assert!(quote_changed(&cache, &traded));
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
        /// 批量报价的脚本化返回(每次调用弹出一组)。
        batch_quotes: std::sync::Mutex<Vec<Vec<crate::models::market::Quote>>>,
        /// 批量报价收到的代码 —— 断言「回源的是项目符号」。
        batch_symbols: std::sync::Mutex<Vec<String>>,
    }

    impl ScriptedSource {
        fn new() -> Self {
            Self {
                status_responses: std::sync::Mutex::new(Vec::new()),
                snapshots: std::sync::Mutex::new(Vec::new()),
                snapshot_calls: AtomicU32::new(0),
                batch_quotes: std::sync::Mutex::new(Vec::new()),
                batch_symbols: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl MarketSource for ScriptedSource {
        fn name(&self) -> &'static str {
            "tickflow"
        }

        fn supports(&self, dataset: Dataset) -> bool {
            dataset == Dataset::Realtime
        }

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
        async fn quotes_batch(
            &self,
            symbols: &[String],
        ) -> AppResult<Vec<crate::models::market::Quote>> {
            self.batch_symbols
                .lock()
                .unwrap()
                .extend_from_slice(symbols);
            Ok(self.batch_quotes.lock().unwrap().remove(0))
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
        async fn financials(&self, _code: &str) -> AppResult<crate::models::market::Financials> {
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
        let resolver = crate::services::data_source::resolver_for_test(src.clone()).await;
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());
        let bus = crate::routes::ws::MarketBroadcaster::new();

        let outcome =
            drive_one_tick(&resolver, &cache, &health, None, &bus, &new_hot_codes()).await;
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
        let resolver = crate::services::data_source::resolver_for_test(src.clone()).await;
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());
        let bus = crate::routes::ws::MarketBroadcaster::new();

        let outcome =
            drive_one_tick(&resolver, &cache, &health, None, &bus, &new_hot_codes()).await;
        assert!(matches!(outcome, TickOutcome::Idle));
        assert_eq!(src.snapshot_calls.load(Ordering::SeqCst), 0);
    }

    /// 一只票的报价(测试用)。
    fn quote_of(code: &str, price: f64) -> crate::models::market::Quote {
        crate::models::market::Quote {
            code: code.into(),
            name: String::new(),
            price,
            change: 0.0,
            change_pct: 0.0,
            open: price,
            prev_close: price,
            high: price,
            low: price,
            volume: 100,
            amount: 1_000.0,
            turnover_pct: None,
            pe_ttm: None,
            pb: None,
            timestamp: Utc
                .with_ymd_and_hms(2026, 9, 28, 1, 30, 0)
                .unwrap()
                .with_timezone(&CST),
        }
    }

    /// 「有人在看」的票必须被额外刷新并推进总线。
    ///
    /// ★ 全市场快照只覆盖 TOP_N(按涨跌幅排序) —— 用户在看的那只票多半
    ///   不在里面。而个股分析页**不再轮询**个股详情接口 ⇒ 它的实时价
    ///   只能靠这条推送, 不刷就冻住(点位提醒也就不会触发)。
    #[tokio::test]
    async fn hot_codes_are_refreshed_and_pushed() {
        let src = Arc::new(ScriptedSource::new());
        src.batch_quotes
            .lock()
            .unwrap()
            .push(vec![quote_of("SH600519", 10.0)]);
        let cache = new_quote_cache();
        let bus = crate::routes::ws::MarketBroadcaster::new();
        let mut rx = bus.subscribe();
        let hot = new_hot_codes();
        track_hot(&hot, "600519");

        refresh_hot_quotes(
            src.as_ref(),
            &cache,
            None,
            &bus,
            &hot,
            &std::collections::HashSet::new(),
        )
        .await;

        // 回源用的是**项目符号** —— 上游只认这一种拼法。
        assert_eq!(
            src.batch_symbols.lock().unwrap().clone(),
            vec!["SH600519".to_string()]
        );
        // 报价进了缓存。
        assert_eq!(cache.get("SH600519").map(|q| q.price), Some(10.0));
        // 总线上推了这条报价 —— 前端靠它更新页面上的价格。
        match rx.try_recv().expect("quote event") {
            crate::routes::ws::MarketEvent::Quote { code, .. } => assert_eq!(code, "SH600519"),
            other => panic!("expected a quote event, got {other:?}"),
        }
    }

    /// 本轮快照已经覆盖到的票 —— 不用再回源(快照刚刷过)。
    #[tokio::test]
    async fn hot_codes_inside_the_snapshot_are_not_refetched() {
        let src = Arc::new(ScriptedSource::new());
        let cache = new_quote_cache();
        let bus = crate::routes::ws::MarketBroadcaster::new();
        let hot = new_hot_codes();
        track_hot(&hot, "600519");
        let mut snap = std::collections::HashSet::new();
        snap.insert("SH600519".to_string());

        refresh_hot_quotes(src.as_ref(), &cache, None, &bus, &hot, &snap).await;

        assert!(src.batch_symbols.lock().unwrap().is_empty());
    }

    /// 过期时间到了的票不再刷新; 重新登记会续期。
    #[test]
    fn hot_codes_expire_and_renew() {
        let hot = new_hot_codes();
        track_hot(&hot, "600519");
        assert_eq!(active_hot_codes(&hot), vec!["600519".to_string()]);

        // 过期的会被清掉
        hot.insert(
            "000001".to_string(),
            Instant::now() - Duration::from_secs(1),
        );
        assert_eq!(active_hot_codes(&hot), vec!["600519".to_string()]);
        assert!(!hot.contains_key("000001"));

        // 重新登记 = 续期(有效期往后推)
        track_hot(&hot, "600519");
        assert_eq!(active_hot_codes(&hot).len(), 1);
    }

    #[tokio::test]
    async fn drive_one_tick_uses_disabled_client_as_upstream() {
        // Sanity check: a `TickflowClient::disabled()` propagates UpstreamTickflow
        // through the sampler, which records a failure.
        let src: Arc<dyn MarketSource> = Arc::new(TickflowClient::disabled());
        let resolver = crate::services::data_source::resolver_for_test(src.clone()).await;
        let cache = new_quote_cache();
        let health = Arc::new(AtomicMarketHealth::new());
        let bus = crate::routes::ws::MarketBroadcaster::new();

        let _ = drive_one_tick(&resolver, &cache, &health, None, &bus, &new_hot_codes()).await;
        assert_eq!(health.current(), MarketHealth::Healthy, "1 failure only");
        let _ = drive_one_tick(&resolver, &cache, &health, None, &bus, &new_hot_codes()).await;
        let _ = drive_one_tick(&resolver, &cache, &health, None, &bus, &new_hot_codes()).await;
        assert_eq!(health.current(), MarketHealth::Degraded, "after 3 failures");
    }
}
