//! 个股 service。
//!
//! 读取 [`stock_basic`] 时走启动期装载的 `Arc<DashMap>`,报价读 Redis
//! (TTL 5s),缓存未命中时回源 TickFlow 单次拉取。
//! intraday 与 fundamentals 直接走 TickFlow。
//!
//! 自选 JOIN 是单条 SQL(按调用者隔离),没有 N+1。

use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::codes::Code;
use crate::models::market::{Financials, Fundamentals, IntradayPoint, Quote};
use crate::services::data_source::DataSourceResolver;

/// Cached stock profile loaded once at startup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StockProfile {
    pub code: String,
    pub name: String,
    pub market: String,
    pub industry: Option<String>,
    pub list_date: Option<String>,
    pub status: String,
}

/// Combined payload returned by `GET /stocks/:code`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StockDetail {
    pub code: String,
    pub name: String,
    pub market: String,
    pub industry: String,
    pub list_date: Option<String>,
    pub status: String,
    pub quote: Quote,
    pub is_watchlisted: bool,
    /// 报价是**降级**来的(上游拿不到, 退回最后一次已知 / 本地收盘价)。
    /// 前端据此显示「数据滞后」, 而不是把旧价当实时价。
    pub degraded: bool,
}

/// How long the financial statements stay cached — they change once a
/// quarter.
const FUNDAMENTALS_TTL: u64 = 86_400;

/// How long a past trading day's minute bars stay cached.
const INTRADAY_PAST_TTL: u64 = 3600;

/// How long today's minute bars stay cached — short, so the live chart
/// keeps ticking.
const INTRADAY_TODAY_TTL: u64 = 5;

/// Whether the `YYYY-MM-DD` string is today in CST.
fn is_today(date: &str) -> bool {
    chrono::Utc::now()
        .with_timezone(&crate::models::market::CST)
        .format("%Y-%m-%d")
        .to_string()
        == date
}

/// 单次上游报价的**硬时限**。
///
/// HTTP 客户端自己有 8 秒超时, 但一次「回源」可能包含翻页/降级/重试,
/// 总时长不可控。报价挂住 → 整个请求挂住 → 反向代理掐断连接 → 前端看到
/// 一句没头没尾的 500。这里给上游报价本身加一道闸: 超时按「上游不可用」
/// 处理, 走降级链(最后一次已知报价 / 本地收盘价)。
const UPSTREAM_QUOTE_TIMEOUT: Duration = Duration::from_secs(10);

/// Redis key used by the sampler; stock service reads the same
/// key on a cache miss. The sampler keys on the exchange symbol
/// (`SZ300285`), not the bare ticker.
fn redis_quote_key(symbol: &str) -> String {
    format!("market:snapshot:{symbol}")
}

/// Load all `stock_basic` rows into a `DashMap` so the profile lookup
/// never hits Postgres. Called from `AppState::new` during bootstrap.
/// The map is the source of truth for profile data — stock detail always
/// reads from it first; only the watchlist flag and quote need a
/// per-request DB / Redis hit.
pub async fn load_profiles(db: &PgPool) -> AppResult<Arc<DashMap<String, StockProfile>>> {
    let rows: Vec<StockProfile> = sqlx::query_as::<_, StockProfileRow>(
        "SELECT code, name, market, industry, list_date, status FROM stock_basic",
    )
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load_profiles: {e}")))?
    .into_iter()
    .map(Into::into)
    .collect();

    let map: DashMap<String, StockProfile> = DashMap::with_capacity(rows.len());
    for p in rows {
        map.insert(p.code.clone(), p);
    }
    Ok(Arc::new(map))
}

#[derive(sqlx::FromRow)]
struct StockProfileRow {
    code: String,
    name: String,
    market: String,
    industry: Option<String>,
    list_date: Option<chrono::NaiveDate>,
    status: String,
}

impl From<StockProfileRow> for StockProfile {
    fn from(r: StockProfileRow) -> Self {
        Self {
            code: r.code,
            name: r.name,
            market: r.market,
            industry: r.industry,
            list_date: r.list_date.map(|d| d.to_string()),
            status: r.status,
        }
    }
}

// ---------------------------------------------------------------------------
// Detail — combines profile + quote + watchlist membership.
// ---------------------------------------------------------------------------

pub struct StockService<'a> {
    pub profiles: &'a Arc<DashMap<String, StockProfile>>,
    pub quotes: &'a Arc<DashMap<String, Quote>>,
    /// 行情源解析器 —— 每个能力按 Dataset 解析生效源。
    pub resolver: &'a DataSourceResolver,
    pub db: &'a PgPool,
    /// 「有人在看」的登记表 —— 看过一只票, 采样器就顺手刷新它。
    pub hot: &'a crate::jobs::market_sampler::HotCodes,
}

impl<'a> StockService<'a> {
    /// `GET /stocks/:code` payload.
    pub async fn detail(
        &self,
        code: &Code,
        user_id: Uuid,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<StockDetail> {
        // 这只票现在「有人在看」—— 采样器会持续刷新它并推进实时总线,
        // 前端不用再轮询个股详情接口也能拿到实时价。
        crate::jobs::market_sampler::track_hot(self.hot, &code.bare);
        let profile = self.profile(code).await?;
        let (quote, degraded) = self.quote_with_refill(&code.symbol, redis).await?;
        let is_watchlisted = self.watchlisted(user_id, code).await?;
        Ok(StockDetail {
            code: profile.code,
            name: profile.name,
            market: profile.market,
            industry: profile.industry.unwrap_or_default(),
            list_date: profile.list_date,
            status: profile.status,
            quote,
            is_watchlisted,
            degraded,
        })
    }

    /// `GET /stocks/:code/intraday` — the latest session.
    pub async fn intraday(&self, code: &Code) -> AppResult<Vec<IntradayPoint>> {
        self.profile(code).await?;
        let source = self.resolver.resolve_required(Dataset::Intraday).await?;
        source.intraday(&code.symbol).await
    }

    /// `GET /stocks/:code/intraday?date=` — one past trading day.
    ///
    /// Past days are cached for an hour (they never change); today is
    /// cached for a few seconds so the live chart still ticks.
    pub async fn intraday_on(
        &self,
        code: &Code,
        date: &str,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Vec<IntradayPoint>> {
        self.profile(code).await?;
        let mut redis = redis;
        let cache_key = format!("market:intraday:{}:{date}", code.symbol);
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(points) = serde_json::from_str::<Vec<IntradayPoint>>(&json) {
                    return Ok(points);
                }
            }
        }
        let source = self.resolver.resolve_required(Dataset::Intraday).await?;
        let points = source.intraday_on(&code.symbol, date).await?;
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&points) {
                let ttl = if is_today(date) {
                    INTRADAY_TODAY_TTL
                } else {
                    INTRADAY_PAST_TTL
                };
                let _: redis::RedisResult<()> = conn.set_ex(&cache_key, payload, ttl).await;
            }
        }
        Ok(points)
    }

    /// `GET /stocks/:code/fundamentals`.
    ///
    /// The financial statements change once a quarter, so they are cached
    /// for a day; the valuation ratios are computed from the live price.
    pub async fn fundamentals(
        &self,
        code: &Code,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Fundamentals> {
        let profile = self.profile(code).await?;
        let mut redis = redis;

        // The statements — cached for a day.
        let cache_key = format!("market:financials:{}", code.symbol);
        let financials = if let Some(conn) = redis.as_mut() {
            match conn.get::<_, Option<String>>(&cache_key).await {
                Ok(Some(json)) => serde_json::from_str::<Financials>(&json).ok(),
                _ => None,
            }
        } else {
            None
        };
        let financials = match financials {
            Some(f) => f,
            None => {
                let source = self.resolver.resolve_required(Dataset::Financials).await?;
                let f = source.financials(&code.symbol).await?;
                if let Some(conn) = redis.as_mut() {
                    if let Ok(payload) = serde_json::to_string(&f) {
                        let _: redis::RedisResult<()> =
                            conn.set_ex(&cache_key, payload, FUNDAMENTALS_TTL).await;
                    }
                }
                f
            }
        };

        // The price — the valuation ratios are derived from it.
        let price = self
            .quote_with_refill(&code.symbol, redis)
            .await
            .ok()
            .map(|(q, _degraded)| q.price);

        let market_cap = price.zip(financials.total_shares).map(|(p, s)| p * s);
        let float_cap = price.zip(financials.float_shares).map(|(p, s)| p * s);
        let pe = price
            .zip(financials.eps)
            .and_then(|(p, e)| (e > 0.0).then_some(p / e));
        let pb = price
            .zip(financials.bps)
            .and_then(|(p, b)| (b > 0.0).then_some(p / b));
        let ps = market_cap
            .zip(financials.revenue)
            .and_then(|(m, r)| (r > 0.0).then_some(m / r));

        Ok(Fundamentals {
            name: profile.name,
            industry: profile.industry.unwrap_or_default(),
            listing_date: financials.listing_date,
            period_end: financials.period_end,
            announce_date: financials.announce_date,
            price,
            pe,
            pb,
            ps,
            market_cap,
            float_cap,
            roe: financials.roe,
            roa: financials.roa,
            gross_margin: financials.gross_margin,
            net_margin: financials.net_margin,
            revenue_yoy: financials.revenue_yoy,
            net_income_yoy: financials.net_income_yoy,
            eps: financials.eps,
            bps: financials.bps,
            ocfps: financials.ocfps,
            debt_to_asset_ratio: financials.debt_to_asset_ratio,
            total_assets: financials.total_assets,
            total_liabilities: financials.total_liabilities,
            total_equity: financials.total_equity,
            revenue: financials.revenue,
            net_income: financials.net_income,
            net_operating_cash_flow: financials.net_operating_cash_flow,
            capex: financials.capex,
            total_shares: financials.total_shares,
            float_shares: financials.float_shares,
        })
    }

    // ----- internals ---------------------------------------------------------

    /// Profile lookup — the exact key first (a few `stock_basic` rows carry
    /// the prefixed spelling), then the bare ticker.
    ///
    /// 内存表是**启动时的快照**(`stock_basic`)。而日同步写的是
    /// `instrument_profile` —— 数据源换过之后老表可能是空的, 内存没命中
    /// 就回库查一次, 免得整个个股页 404。
    async fn profile(&self, code: &Code) -> AppResult<StockProfile> {
        profile_with_fallback(self.profiles, self.db, code).await
    }

    /// Quote path: DashMap cache (3s sampler) → Redis (5s) → upstream refill.
    /// 缓存未命中时只调一次上游,结果回写 DashMap 供下次直接读。
    /// The cache and the Redis snapshot are both keyed by the exchange
    /// symbol (`SZ300285`), which is what the sampler writes.
    ///
    /// ★ 上游拿不到时**降级**, 不让整个个股页变空(AGENTS.md「降级不是错误」):
    ///   ① Redis 里上一次成功的报价(`market:quote:last:{symbol}`);
    ///   ② 本地日线的最新收盘价。
    /// 两种兜底都会把 `degraded` 置上, 前端据此显示「数据滞后」。
    async fn quote_with_refill(
        &self,
        symbol: &str,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<(Quote, bool)> {
        if let Some(q) = self.quotes.get(symbol).map(|q| q.value().clone()) {
            tracing::debug!(symbol, "个股报价: 命中内存缓存");
            return Ok((q, false));
        }
        let mut redis = redis;
        if let Some(conn) = redis.as_mut() {
            let key = redis_quote_key(symbol);
            // Redis 抖一下不该让整个个股页报错 —— 拿不到就回源。
            let cached: Option<String> = match conn.get(&key).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(err = %e, symbol, "读取行情快照失败 —— 继续回源");
                    None
                }
            };
            if let Some(json) = cached {
                if let Ok(q) = serde_json::from_str::<Quote>(&json) {
                    tracing::debug!(symbol, "个股报价: 命中 Redis 快照");
                    return Ok((q, false));
                }
            }
        }
        // Refill — single upstream call. Result is cached back into the
        // DashMap so the next caller pays nothing.
        let source = self.resolver.resolve_required(Dataset::Realtime).await?;
        // 上游报价有硬时限 —— 挂着比报错更糟(见常量注释)。
        let upstream = tokio::time::timeout(UPSTREAM_QUOTE_TIMEOUT, source.quote(symbol)).await;
        let outcome = match upstream {
            Ok(result) => result,
            Err(_) => Err(AppError::UpstreamDataSource(format!(
                "上游报价超时（{} 秒）",
                UPSTREAM_QUOTE_TIMEOUT.as_secs()
            ))),
        };
        match outcome {
            Ok(q) => {
                tracing::debug!(symbol, provider = source.name(), "个股报价: 回源成功");
                self.quotes.insert(symbol.to_string(), q.clone());
                Ok((q, false))
            }
            Err(e) => {
                tracing::warn!(err = %e, symbol, "上游报价不可用 —— 退回最后一次已知报价");
                match self.last_known_quote(symbol, redis).await {
                    Some(q) => {
                        tracing::info!(symbol, "个股报价: 降级到最后一次已知报价");
                        Ok((q, true))
                    }
                    None => {
                        tracing::warn!(symbol, "个股报价: 上游与兜底都拿不到 —— 返回错误");
                        Err(e)
                    }
                }
            }
        }
    }

    /// 最后一次已知的报价 —— 上游拿不到时的兜底。
    ///
    /// ① Redis 里上一次成功的报价(`market:quote:last:{symbol}`);
    /// ② 本地日线的最新收盘价(收市后 / 上游未覆盖该标的时)。
    async fn last_known_quote(
        &self,
        symbol: &str,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> Option<Quote> {
        if let Some(conn) = redis {
            let key = format!("market:quote:last:{symbol}");
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&key).await {
                if let Ok(q) = serde_json::from_str::<Quote>(&json) {
                    return Some(q);
                }
            }
        }
        self.last_close_quote(symbol).await
    }

    /// 本地日线的最新收盘价 —— 上游没覆盖该标的时的兜底报价。
    ///
    /// 取最近两根日线: 最新一根是收盘价, 上一根是前收盘 —— 涨跌幅口径与
    /// 实时行情一致。**这是真实的历史收盘价, 不是估算值**。
    async fn last_close_quote(&self, symbol: &str) -> Option<Quote> {
        let bare = symbol.get(2..)?;
        let rows: Vec<(chrono::NaiveDate, f64, i64, f64)> = sqlx::query_as(
            "SELECT trade_date, close::float8, volume, amount::float8 FROM daily_bars
             WHERE code = $1 ORDER BY trade_date DESC LIMIT 2",
        )
        .bind(bare)
        .fetch_all(self.db)
        .await
        .ok()?;
        let (date, close, volume, amount) = *rows.first()?;
        let prev_close = rows.get(1).map(|r| r.1).unwrap_or(close);
        let change = close - prev_close;
        let change_pct = if prev_close > 0.0 {
            change / prev_close * 100.0
        } else {
            0.0
        };
        let timestamp = date
            .and_hms_opt(0, 0, 0)?
            .and_utc()
            .with_timezone(&crate::models::market::CST);
        Some(Quote {
            code: symbol.to_string(),
            name: String::new(),
            price: close,
            change,
            change_pct,
            open: close,
            prev_close,
            high: close,
            low: close,
            volume,
            amount,
            turnover_pct: None,
            pe_ttm: None,
            pb: None,
            timestamp,
        })
    }

    /// Single-row JOIN against `watchlist` for `(user_id, code)` — no N+1.
    /// Both spellings are checked because `watchlist.code` holds the bare
    /// ticker while a few rows were seeded with the prefixed form.
    ///
    /// ★ 「是否自选」只是个角标 —— 查库失败不该让整个个股页报错。
    ///   数据库抖一下就退化成「未自选」(角标少一颗), 页面照常出数据。
    async fn watchlisted(&self, user_id: Uuid, code: &Code) -> AppResult<bool> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT 1::bigint FROM watchlist WHERE user_id = $1 AND code = ANY($2) LIMIT 1",
        )
        .bind(user_id)
        .bind(&[code.bare.clone(), code.symbol.clone()])
        .fetch_optional(self.db)
        .await
        .map_err(|e| {
            tracing::warn!(err = %e, code = %code.bare, "自选标记查询失败 —— 按「未自选」处理");
            e
        })
        .unwrap_or(None);
        Ok(row.is_some())
    }
}

/// Helper used by the route layer when wiring the per-request service.
/// Centralised here so `routes::stocks` doesn't have to repeat the tuple
/// gymnastics (and so tests can borrow it).
pub fn make_service<'a>(state: &'a crate::state::AppState) -> StockService<'a> {
    StockService {
        profiles: &state.profiles,
        quotes: &state.quotes,
        resolver: &state.data_sources,
        db: &state.db,
        hot: &state.hot_codes,
    }
}

/// Free-float share count of an instrument, cached in Redis for a day.
///
/// The daily volume is reported in 手 (lots), so the share count turns it
/// into a turnover rate. `None` when the upstream doesn't publish it.
pub async fn float_shares(
    resolver: &DataSourceResolver,
    symbol: &str,
    redis: Option<&mut redis::aio::ConnectionManager>,
) -> Option<f64> {
    const TTL: u64 = 86_400;
    let mut redis = redis;
    let cache_key = format!("market:float_shares:{symbol}");
    if let Some(conn) = redis.as_mut() {
        if let Ok(Some(v)) = conn.get::<_, Option<f64>>(&cache_key).await {
            return Some(v);
        }
    }
    let source = resolver.resolve(Dataset::Instruments).await?;
    let shares = source.float_shares(symbol).await?;
    if let Some(conn) = redis.as_mut() {
        let _: redis::RedisResult<()> = conn.set_ex(&cache_key, shares, TTL).await;
    }
    Some(shares)
}

/// Look a stock profile up in the startup-loaded cache.
///
/// The exact key wins — a few `stock_basic` rows are seeded with the
/// prefixed spelling (`SZ000001`) — otherwise the bare ticker is used.
pub fn find_profile(
    profiles: &DashMap<String, StockProfile>,
    code: &Code,
) -> AppResult<StockProfile> {
    profiles
        .get(&code.symbol)
        .map(|p| p.value().clone())
        .or_else(|| profiles.get(&code.bare).map(|p| p.value().clone()))
        .ok_or(AppError::NotFoundStock)
}

/// 标的资料 —— 内存维表 → 本地维表。
///
/// 内存表是**启动时的快照**(`stock_basic`); 而日同步写的是
/// `instrument_profile` —— 数据源换过之后老表可能是空的, 内存没命中就回库
/// 查一次, 免得整个个股页 404。
pub async fn profile_with_fallback(
    profiles: &DashMap<String, StockProfile>,
    db: &PgPool,
    code: &Code,
) -> AppResult<StockProfile> {
    match find_profile(profiles, code) {
        Ok(p) => Ok(p),
        Err(e) => match profile_from_db(db, code).await {
            Some(p) => Ok(p),
            None => Err(e),
        },
    }
}

/// 本地维表兜底 —— `instrument_profile`(日同步写的) → `stock_basic`(老维表)。
pub async fn profile_from_db(db: &PgPool, code: &Code) -> Option<StockProfile> {
    // ① 日同步写的维表 —— 数据源换过之后它才是权威的那张。
    let row: Option<(String, Option<chrono::NaiveDate>)> =
        sqlx::query_as("SELECT name, listing_date FROM instrument_profile WHERE code = $1")
            .bind(&code.bare)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    if let Some((name, listing_date)) = row {
        return Some(StockProfile {
            code: code.bare.clone(),
            name,
            market: code.symbol.chars().take(2).collect(),
            industry: None,
            list_date: listing_date.map(|d| d.to_string()),
            status: "listed".to_string(),
        });
    }
    // ② 老维表 —— 启动时那张内存表的底稿。
    let row: Option<StockProfileRow> = sqlx::query_as(
        "SELECT code, name, market, industry, list_date, status FROM stock_basic WHERE code = $1",
    )
    .bind(&code.bare)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    row.map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(code: &str, name: &str) -> StockProfile {
        StockProfile {
            code: code.to_string(),
            name: name.to_string(),
            market: "SZ".to_string(),
            industry: None,
            list_date: None,
            status: "listed".to_string(),
        }
    }

    fn service_with(profiles: Vec<StockProfile>) -> DashMap<String, StockProfile> {
        let map = DashMap::with_capacity(profiles.len());
        for p in profiles {
            map.insert(p.code.clone(), p);
        }
        map
    }

    #[test]
    fn profile_falls_back_to_the_bare_ticker() {
        let profiles = service_with(vec![profile("300285", "国瓷材料")]);
        let code = crate::models::codes::normalize("300285").unwrap();
        assert_eq!(find_profile(&profiles, &code).unwrap().name, "国瓷材料");
    }

    #[test]
    fn profile_matches_the_prefixed_spelling_too() {
        let profiles = service_with(vec![profile("SZ000001", "平安银行")]);
        let code = crate::models::codes::normalize("SZ000001").unwrap();
        assert_eq!(find_profile(&profiles, &code).unwrap().name, "平安银行");
    }

    #[test]
    fn unknown_code_reports_not_found() {
        let profiles = service_with(vec![profile("300285", "国瓷材料")]);
        let code = crate::models::codes::normalize("600519").unwrap();
        assert!(matches!(
            find_profile(&profiles, &code),
            Err(AppError::NotFoundStock)
        ));
    }

    #[tokio::test]
    async fn the_memory_profile_wins_and_never_touches_the_database() {
        // 内存维表命中时不回库 —— 「日同步写的是 instrument_profile」那个
        // 兜底只在内存没命中时才生效。
        let profiles = service_with(vec![profile("300285", "国瓷材料")]);
        let code = crate::models::codes::normalize("300285").unwrap();
        let found = profile_with_fallback(&profiles, &crate::state::dummy_pool(), &code)
            .await
            .expect("profile");
        assert_eq!(found.name, "国瓷材料");
    }
}
