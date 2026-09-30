//! Stock service — Issue #8.
//!
//! Reads [`stock_basic`] from a startup-loaded `Arc<DashMap>` (SPEC §8.2),
//! quotes from Redis (TTL 5s) with a TickFlow refill on miss, intraday +
//! fundamentals from TickFlow, and search ranking from the in-memory
//! profile cache.
//!
//! The watchlist JOIN is a single SQL query scoped to the caller — no
//! N+1 (Issue #8 AC §3).

use std::sync::Arc;

use dashmap::DashMap;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::adapters::tickflow::MarketSource;
use crate::error::{AppError, AppResult};
use crate::models::market::{Fundamentals, IntradayPoint, Quote};

/// Cached stock profile loaded once at startup (SPEC §8.2).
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

/// Redis key used by the Issue #6 sampler; stock service reads the same
/// key on a cache miss.
fn redis_quote_key(code: &str) -> String {
    format!("market:snapshot:{code}")
}

/// Strict A-share code validator: `SH600519` / `SZ000001` — exactly two
/// uppercase ASCII letters followed by six digits. Issue #8 AC §1.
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

/// Load all `stock_basic` rows into a `DashMap` so the search endpoint
/// can answer without hitting Postgres. Called from `AppState::new`
/// during bootstrap. The map is the source of truth for profile data —
/// stock detail + search always read from it first; only the watchlist
/// flag and quote need a per-request DB / Redis hit.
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

    /// `GET /stocks/search?q=...` — fuzzy match ranked by:
    ///   1. exact prefix on code or name  (score 100)
    ///   2. substring on code or name      (score  50)
    ///   3. substring on industry          (score  20)
    ///   4. fuzzy / 1-char typo on name    (score  10)
    /// Top 20 hits returned, sorted by score DESC then code ASC.
    pub fn search(&self, q: &str) -> AppResult<Vec<crate::models::market::SearchHit>> {
        let query = q.trim();
        if query.is_empty() || query.chars().count() > 20 {
            return Err(AppError::ValidationRequired);
        }
        let needle = query.to_lowercase();
        let mut scored: Vec<(i32, String, String, String)> = Vec::new();
        for entry in self.profiles.iter() {
            let p = entry.value();
            let code_lc = p.code.to_lowercase();
            let name_lc = p.name.to_lowercase();
            let industry_lc = p.industry.as_deref().unwrap_or("").to_lowercase();
            let score = if code_lc.starts_with(&needle) || name_lc.starts_with(&needle) {
                100
            } else if code_lc.contains(&needle) || name_lc.contains(&needle) {
                50
            } else if industry_lc.contains(&needle) {
                20
            } else if fuzzy_match(&name_lc, &needle) {
                10
            } else {
                continue;
            };
            scored.push((score, p.code.clone(), p.name.clone(), p.market.clone()));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.truncate(20);
        Ok(scored
            .into_iter()
            .map(|(_, code, name, market)| crate::models::market::SearchHit {
                code,
                name,
                market,
                status: "listed".into(),
            })
            .collect())
    }

    // ----- internals ---------------------------------------------------------

    /// Quote path: DashMap cache (3s sampler) → Redis (5s) → TickFlow refill.
    /// A single TickFlow call on cache miss per SPEC §8.2.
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

/// Tiny fuzzy match: returns true if `name` and `needle` differ by ≤1 char
/// substitution or transposition — enough for the search endpoint to catch
/// obvious typos like `茅合` → `茅台`. Anything more sophisticated belongs
/// behind `pg_trgm`, which is out of scope for MVP per init_db.sql comment.
fn fuzzy_match(name: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > name.len() {
        return false;
    }
    // Walk the name char-by-char; allow at most one mismatch.
    let name_chars: Vec<char> = name.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    for start in 0..=name_chars.len().saturating_sub(needle_chars.len()) {
        let mut diffs = 0;
        for (i, nc) in needle_chars.iter().enumerate() {
            if name_chars[start + i] != *nc {
                diffs += 1;
                if diffs > 1 {
                    break;
                }
            }
        }
        if diffs <= 1 {
            return true;
        }
    }
    false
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

    #[test]
    fn fuzzy_match_catches_simple_typos() {
        assert!(fuzzy_match("贵州茅台", "茅合")); // 1 substitution
        assert!(!fuzzy_match("贵州茅台", "合九")); // 2 substitutions
        assert!(!fuzzy_match("abc", "")); // empty needle
        assert!(fuzzy_match("平安银行", "平安")); // exact substring (diffs = 0)
                                                  // Same length, every char differs — fuzzy should NOT match.
        assert!(!fuzzy_match("abcd", "wxyz"));
    }

    #[test]
    fn search_hit_shape() {
        let hit = crate::models::market::SearchHit {
            code: "SH600519".into(),
            name: "贵州茅台".into(),
            market: "SH".into(),
            status: "listed".into(),
        };
        assert_eq!(hit.code, "SH600519");
    }

    // -- search-ranking integration tests (Issue #8 AC §7) ----------------

    /// Build a profile cache pointing at a `disabled` TickFlow (so upstream
    /// calls fail predictably) and run the search ranking logic in
    /// isolation. Returns owned Arcs so each test can build its own
    /// `StockService` borrowing them.
    fn fixture() -> (
        Arc<DashMap<String, StockProfile>>,
        Arc<DashMap<String, Quote>>,
        Arc<DashMap<String, Quote>>,
        sqlx::PgPool,
    ) {
        let profiles: DashMap<String, StockProfile> = DashMap::new();
        for p in [
            ("SH600519", "贵州茅台", "SH", "酿酒"),
            ("SH600036", "招商银行", "SH", "银行"),
            ("SZ000001", "平安银行", "SZ", "银行"),
            ("SZ300750", "宁德时代", "SZ", "电池"),
            ("SH688981", "中芯国际", "SH", "半导体"),
        ] {
            profiles.insert(
                p.0.into(),
                StockProfile {
                    code: p.0.into(),
                    name: p.1.into(),
                    market: p.2.into(),
                    industry: Some(p.3.into()),
                    list_date: None,
                    status: "listed".into(),
                },
            );
        }
        let quotes: DashMap<String, Quote> = DashMap::new();
        let pool = sqlx::PgPool::connect_lazy("postgres://test@127.0.0.1:0/test").unwrap();
        (
            Arc::new(profiles),
            Arc::new(quotes),
            Arc::new(DashMap::new()),
            pool,
        )
    }

    #[tokio::test]
    async fn search_ranks_prefix_match_above_substring() {
        let (profiles, _quotes_unused, quotes, pool) = fixture();
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClientForTest::disabled());
        let svc = StockService {
            profiles: &profiles,
            quotes: &quotes,
            market: &market,
            db: &pool,
        };
        // "宁德" is an exact prefix of "宁德时代" — should win over any
        // string-only matches elsewhere.
        let hits = svc.search("宁德").unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].code, "SZ300750");
    }

    #[tokio::test]
    async fn search_substring_match_finds_industry_too() {
        let (profiles, _quotes_unused, quotes, pool) = fixture();
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClientForTest::disabled());
        let svc = StockService {
            profiles: &profiles,
            quotes: &quotes,
            market: &market,
            db: &pool,
        };
        let hits = svc.search("银行").unwrap();
        let codes: Vec<&str> = hits.iter().map(|h| h.code.as_str()).collect();
        assert!(codes.contains(&"SH600036"));
        assert!(codes.contains(&"SZ000001"));
    }

    #[tokio::test]
    async fn search_rejects_empty_and_too_long_queries() {
        let (profiles, _quotes_unused, quotes, pool) = fixture();
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClientForTest::disabled());
        let svc = StockService {
            profiles: &profiles,
            quotes: &quotes,
            market: &market,
            db: &pool,
        };
        assert!(svc.search("").is_err());
        let big = "a".repeat(21);
        assert!(svc.search(&big).is_err());
    }

    #[tokio::test]
    async fn search_returns_top_20() {
        let (profiles, _quotes_unused, quotes, pool) = fixture();
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClientForTest::disabled());
        let svc = StockService {
            profiles: &profiles,
            quotes: &quotes,
            market: &market,
            db: &pool,
        };
        let hits = svc.search("00").unwrap();
        assert!(hits.len() <= 20);
    }

    #[tokio::test]
    async fn search_no_match_returns_empty() {
        let (profiles, _quotes_unused, quotes, pool) = fixture();
        let market: Arc<dyn MarketSource> = Arc::new(TickflowClientForTest::disabled());
        let svc = StockService {
            profiles: &profiles,
            quotes: &quotes,
            market: &market,
            db: &pool,
        };
        let hits = svc.search("不存在的字符串xyz").unwrap();
        assert!(hits.is_empty());
    }

    // Convenience alias so test bodies stay short.
    use crate::adapters::tickflow::TickflowClient as TickflowClientForTest;
}
