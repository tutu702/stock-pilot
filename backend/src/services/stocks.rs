//! 个股 service。
//!
//! 读取 [`stock_basic`] 时走启动期装载的 `Arc<DashMap>`,报价读 Redis
//! (TTL 5s),缓存未命中时回源 TickFlow 单次拉取。
//! intraday 与 fundamentals 直接走 TickFlow。
//!
//! 自选 JOIN 是单条 SQL(按调用者隔离),没有 N+1。

use std::sync::Arc;

use dashmap::DashMap;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::adapters::tickflow::MarketSource;
use crate::error::{AppError, AppResult};
use crate::models::codes::Code;
use crate::models::market::{Financials, Fundamentals, IntradayPoint, Quote};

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
    pub market: &'a Arc<dyn MarketSource>,
    pub db: &'a PgPool,
}

impl<'a> StockService<'a> {
    /// `GET /stocks/:code` payload.
    pub async fn detail(
        &self,
        code: &Code,
        user_id: Uuid,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<StockDetail> {
        let profile = self.profile(code)?;
        let quote = self.quote_with_refill(&code.symbol, redis).await?;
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
        })
    }

    /// `GET /stocks/:code/intraday` — the latest session.
    pub async fn intraday(&self, code: &Code) -> AppResult<Vec<IntradayPoint>> {
        self.profile(code)?;
        self.market.intraday(&code.symbol).await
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
        self.profile(code)?;
        let mut redis = redis;
        let cache_key = format!("market:intraday:{}:{date}", code.symbol);
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(points) = serde_json::from_str::<Vec<IntradayPoint>>(&json) {
                    return Ok(points);
                }
            }
        }
        let points = self.market.intraday_on(&code.symbol, date).await?;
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
        let profile = self.profile(code)?;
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
                let f = self.market.financials(&code.symbol).await?;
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
            .quote_with_refill(&code.symbol, redis.as_deref_mut())
            .await
            .ok()
            .map(|q| q.price);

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
    fn profile(&self, code: &Code) -> AppResult<StockProfile> {
        find_profile(self.profiles, code)
    }

    /// Quote path: DashMap cache (3s sampler) → Redis (5s) → TickFlow refill.
    /// 缓存未命中时只调一次 TickFlow,结果回写 DashMap 供下次直接读。
    /// The cache and the Redis snapshot are both keyed by the exchange
    /// symbol (`SZ300285`), which is what the sampler writes.
    async fn quote_with_refill(
        &self,
        symbol: &str,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Quote> {
        if let Some(q) = self.quotes.get(symbol).map(|q| q.value().clone()) {
            return Ok(q);
        }
        if let Some(conn) = redis {
            let key = redis_quote_key(symbol);
            let cached: Option<String> = conn
                .get(&key)
                .await
                .map_err(|e| AppError::Internal(format!("redis get: {e}")))?;
            if let Some(json) = cached {
                if let Ok(q) = serde_json::from_str::<Quote>(&json) {
                    return Ok(q);
                }
            }
        }
        // Refill — single upstream call. Result is cached back into the
        // DashMap so the next caller pays nothing.
        let q = self.market.quote(symbol).await?;
        self.quotes.insert(symbol.to_string(), q.clone());
        Ok(q)
    }

    /// Single-row JOIN against `watchlist` for `(user_id, code)` — no N+1.
    /// Both spellings are checked because `watchlist.code` holds the bare
    /// ticker while a few rows were seeded with the prefixed form.
    async fn watchlisted(&self, user_id: Uuid, code: &Code) -> AppResult<bool> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT 1::bigint FROM watchlist WHERE user_id = $1 AND code = ANY($2) LIMIT 1",
        )
        .bind(user_id)
        .bind(&[code.bare.clone(), code.symbol.clone()])
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist lookup: {e}")))?;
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
        market: &state.market,
        db: &state.db,
    }
}

/// Free-float share count of an instrument, cached in Redis for a day.
///
/// The daily volume is reported in 手 (lots), so the share count turns it
/// into a turnover rate. `None` when the upstream doesn't publish it.
pub async fn float_shares(
    market: &Arc<dyn MarketSource>,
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
    let shares = market.float_shares(symbol).await?;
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
}
