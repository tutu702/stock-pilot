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
use crate::models::market::{Fundamentals, IntradayPoint, Quote};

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

/// Redis key used by the sampler; stock service reads the same
/// key on a cache miss.
fn redis_quote_key(code: &str) -> String {
    format!("market:snapshot:{code}")
}

/// Strict A-share code validator: `SH600519` / `SZ000001` — exactly two
/// uppercase ASCII letters followed by six digits.
pub fn is_valid_code(code: &str) -> bool {
    if code.len() != 8 {
        return false;
    }
    let bytes = code.as_bytes();
    if !bytes[0].is_ascii_uppercase() || !bytes[1].is_ascii_uppercase() {
        return false;
    }
    bytes[2..].iter().all(|b| b.is_ascii_digit())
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
        code: &str,
        user_id: Uuid,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<StockDetail> {
        if !is_valid_code(code) {
            return Err(AppError::ValidationRequired);
        }
        let profile = self
            .profiles
            .get(code)
            .map(|p| p.value().clone())
            .ok_or(AppError::NotFoundStock)?;
        let quote = self.quote_with_refill(code, redis).await?;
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

    /// `GET /stocks/:code/intraday`.
    pub async fn intraday(&self, code: &str) -> AppResult<Vec<IntradayPoint>> {
        if !is_valid_code(code) {
            return Err(AppError::ValidationRequired);
        }
        if !self.profiles.contains_key(code) {
            return Err(AppError::NotFoundStock);
        }
        self.market.intraday(code).await
    }

    /// `GET /stocks/:code/fundamentals`.
    pub async fn fundamentals(&self, code: &str) -> AppResult<Fundamentals> {
        if !is_valid_code(code) {
            return Err(AppError::ValidationRequired);
        }
        if !self.profiles.contains_key(code) {
            return Err(AppError::NotFoundStock);
        }
        self.market.fundamentals(code).await
    }

    // ----- internals ---------------------------------------------------------

    /// Quote path: DashMap cache (3s sampler) → Redis (5s) → TickFlow refill.
    /// 缓存未命中时只调一次 TickFlow,结果回写 DashMap 供下次直接读。
    async fn quote_with_refill(
        &self,
        code: &str,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Quote> {
        if let Some(q) = self.quotes.get(code).map(|q| q.value().clone()) {
            return Ok(q);
        }
        if let Some(conn) = redis {
            let key = redis_quote_key(code);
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
        let q = self.market.quote(code).await?;
        self.quotes.insert(code.to_string(), q.clone());
        Ok(q)
    }

    /// Single-row JOIN against `watchlist` for `(user_id, code)` — no N+1.
    async fn watchlisted(&self, user_id: Uuid, code: &str) -> AppResult<bool> {
        let row: Option<(i64,)> =
            sqlx::query_as("SELECT 1 FROM watchlist WHERE user_id = $1 AND code = $2 LIMIT 1")
                .bind(user_id)
                .bind(code)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_validator_accepts_well_formed_codes() {
        assert!(is_valid_code("SH600519"));
        assert!(is_valid_code("SZ000001"));
        assert!(is_valid_code("SH688981"));
    }

    #[test]
    fn code_validator_rejects_bad_shapes() {
        assert!(!is_valid_code("sh600519")); // lowercase
        assert!(!is_valid_code("SH60051")); // too short
        assert!(!is_valid_code("SH6005190")); // too long
        assert!(!is_valid_code("1H600519")); // digit where letter expected
        assert!(!is_valid_code("SH60051A")); // non-digit
        assert!(!is_valid_code("")); // empty
        assert!(!is_valid_code("SH 600519")); // space
    }
}
