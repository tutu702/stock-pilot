//! Watchlist service.
//!
//! `enriched()` returns row-level data, `build_enriched_row()` assembles
//! a single row, and `apply_group_filter()` filters by group.

use std::time::Instant;

use chrono::{NaiveDate, Utc};
use rayon::prelude::*;
use redis::AsyncCommands;
use std::collections::HashMap;
use uuid::Uuid;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::jobs::market_sampler::QuoteCache;
use crate::models::market::{derive_turnover_pct, Quote};
use crate::models::watchlist::{
    AssetType, BatchCreateWatchlistInput, CreateGroupInput, CreateWatchlistInput, EnrichedResponse,
    EnrichedRow, PatchGroupInput, PatchWatchlistInput, ReorderGroupsInput, SymbolMetrics, TabStat,
    WatchlistGroup, WatchlistItem, WatchlistListResponse,
};

/// How long a quote fetched on demand (outside the sampler's top-N
/// snapshot) stays valid in Redis.
const ONDEMAND_QUOTE_TTL: u64 = 15;

/// How long the last known quote of a symbol is kept for the fallback.
///
/// When the upstream is unreachable the rows show the price of the last
/// successful fetch instead of a dash — the data is stale, but it is
/// better than nothing (and the response is flagged as degraded).
const LAST_KNOWN_QUOTE_TTL: u64 = 600;

/// Upper bound for the on-demand upstream call.
///
/// The enriched endpoint is a hot path (the table polls it), so a slow or
/// unreachable upstream must degrade to "no price" quickly instead of
/// holding the request open for the SDK's full 8s timeout.
const ONDEMAND_QUOTE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The last known quote of a symbol — the fallback when the upstream fails.
fn last_known_quote_key(symbol: &str) -> String {
    format!("market:quote:last:{symbol}")
}

/// Redis key of an on-demand quote. Distinct from the sampler's
/// `market:snapshot:{code}` key so the two never overwrite each other.
fn quote_cache_key(symbol: &str) -> String {
    format!("market:quote:{symbol}")
}

/// Watchlist service handle. Holds shared DB pool, in-memory quote cache, and
/// optional Redis connection for caching.
pub struct WatchlistService<'a> {
    pub db: &'a sqlx::PgPool,
    pub quotes: &'a crate::jobs::market_sampler::QuoteCache,
    pub redis: Option<redis::aio::ConnectionManager>,
    /// 行情源解析器 —— 用来补拉采样器没取到的报价
    /// (采样器只留全市场涨幅榜前 N)。
    pub resolver: &'a crate::services::data_source::DataSourceResolver,
}

impl<'a> WatchlistService<'a> {
    pub async fn list(
        &self,
        _user_id: Uuid,
        _group: Option<&str>,
        _page: Option<u32>,
        _page_size: Option<u32>,
    ) -> AppResult<WatchlistListResponse> {
        Err(AppError::Internal(
            "watchlist: list implemented via enriched() (stub)".into(),
        ))
    }

    pub async fn enriched(
        &self,
        user_id: Uuid,
        group: Option<&str>,
        ext_columns: &[String],
    ) -> AppResult<EnrichedResponse> {
        // ext_columns is only used to differentiate the cache key.
        let _ = ext_columns;
        let ext_hash = "none";

        let group_key = group.unwrap_or("all");
        let cache_key = crate::models::watchlist::enriched_cache_key(user_id, group_key, ext_hash);

        // 1) Redis cache hit
        if let Some(redis) = self.redis.as_ref() {
            let mut conn = redis.clone();
            match conn.get::<_, Option<String>>(&cache_key).await {
                Ok(Some(json)) => {
                    if let Ok(cached) = serde_json::from_str::<EnrichedResponse>(&json) {
                        return Ok(cached);
                    }
                }
                _ => {} // miss or redis error → fall through to DB
            }
        }

        let started = Instant::now();
        let as_of = today_bj();

        // 2) Single DB pull of the watchlist main table — name and asset_type
        //    are stored redundantly to avoid a JOIN back to stock_basic.
        //    Uses `query_as` (non-macro form) to avoid compile-time schema
        //    dependency; runtime `FromRow` validation will surface any
        //    schema mismatch immediately.
        let items: Vec<WatchlistItem> = sqlx::query_as::<_, WatchlistItem>(
            "SELECT id, user_id, code, symbol, name,
                    asset_type, group_ids, note, starred, added_at, created_at, updated_at
             FROM watchlist
             WHERE user_id = $1
             ORDER BY added_at DESC, id DESC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist enriched select: {e}")))?;

        if items.is_empty() {
            return Ok(EnrichedResponse {
                rows: vec![],
                groups: vec![],
                as_of,
                elapsed_ms: 0,
                tab_stats: HashMap::new(),
                data_source: "tickflow".into(),
            });
        }

        // 3) The ST flags — the price-limit rules read them from
        //    `instrument_profile.is_st`, **never** from the stock's name
        //    (方案 §8.3.1: 名字里带 ST 是过去的快照，改名与摘帽都会失真).
        let st_flags = self.load_st_flags(&items).await;

        // 4) Parallel join: O(1) quote lookup via QuoteCache + metrics calc
        //
        //    The sampler only keeps the market's top movers in the cache,
        //    so an ordinary watchlist stock would have no quote at all
        //    (every price column null). Symbols the sampler missed are
        //    fetched from the upstream in one batched call.
        let (mut quote_map, degraded) = self.resolve_quotes(&items).await;

        // 4b) 换手率 —— 上游快照**不带换手率**（扶摇 / TickFlow 都一样），
        //     换手率由**本地流通股本**推导（与市场看板 `services/market.rs`
        //     同一口径）。股本查不到就留空 ⇒ 界面显示「—」，不编数。
        let float_shares = self.load_float_shares(&items).await;
        for (symbol, quote) in quote_map.iter_mut() {
            derive_turnover_pct(quote, float_shares.get(symbol).copied());
        }

        let rows: Vec<EnrichedRow> = items
            .par_iter()
            .map(|item| {
                let quote = quote_map.get(item.symbol.as_str());
                let is_st = st_flags.get(item.code.as_str()).copied().unwrap_or(false);
                let metrics = compute_metrics(&item.symbol, is_st, as_of, quote);
                build_enriched_row(item, quote, &metrics, as_of)
            })
            .collect();

        // 4) Tab stats — computed over the *unfiltered* rows so the group
        //    bar can show a count and an average change for every tab.
        let tab_stats = compute_tab_stats(&rows);

        // 5) Group filter (application-layer)
        let rows = apply_group_filter(rows, group);

        // 6) groups + counts
        let groups = self.list_groups_with_counts(user_id).await?;

        let resp = EnrichedResponse {
            rows,
            groups,
            as_of,
            elapsed_ms: started.elapsed().as_millis() as u64,
            tab_stats,
            data_source: if degraded {
                "degraded".into()
            } else {
                "tickflow".into()
            },
        };

        // 6) Write cache
        if let Some(redis) = self.redis.as_ref() {
            let mut conn = redis.clone();
            if let Ok(json) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> = conn
                    .set_ex(
                        &cache_key,
                        json,
                        crate::models::watchlist::ENRICHED_CACHE_TTL,
                    )
                    .await;
            }
        }

        Ok(resp)
    }

    /// Per-group member count and equal-weight average change.
    ///
    /// Same figures as the enriched response's `tab_stats`, but computed
    /// without assembling the full row payloads — the sidebar polls them
    /// for the group sub-menu and does not need prices per stock.
    pub async fn group_stats(&self, user_id: Uuid) -> AppResult<HashMap<String, TabStat>> {
        let cache_key = crate::models::watchlist::group_stats_cache_key(user_id);

        if let Some(redis) = self.redis.as_ref() {
            let mut conn = redis.clone();
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(stats) = serde_json::from_str::<HashMap<String, TabStat>>(&json) {
                    return Ok(stats);
                }
            }
        }

        let rows: Vec<(String, Vec<Uuid>)> =
            sqlx::query_as("SELECT symbol, group_ids FROM watchlist WHERE user_id = $1")
                .bind(user_id)
                .fetch_all(self.db)
                .await
                .map_err(|e| AppError::Internal(format!("watchlist group_stats select: {e}")))?;

        let symbols: Vec<String> = rows.iter().map(|(s, _)| s.clone()).collect();

        let (quote_map, _degraded) = self.resolve_quotes_for(&symbols).await;

        let mut buckets: HashMap<String, (usize, Vec<f64>)> = HashMap::new();
        let mut push = |key: &str, pct: Option<f64>| {
            let b = buckets.entry(key.to_string()).or_insert((0, Vec::new()));
            b.0 += 1;
            if let Some(p) = pct.filter(|v| v.is_finite()) {
                b.1.push(p);
            }
        };

        for (symbol, group_ids) in &rows {
            // The quote's `change_pct` is a percentage number; the rest of
            // the project works in decimal fractions.
            let pct = quote_map.get(symbol).map(|q| q.change_pct / 100.0);
            push("all", pct);
            if group_ids.is_empty() {
                push("ungrouped", pct);
            } else {
                for gid in group_ids {
                    push(&gid.to_string(), pct);
                }
            }
        }

        let stats: HashMap<String, TabStat> = buckets
            .into_iter()
            .map(|(key, (count, pcts))| {
                let pct = if pcts.is_empty() {
                    None
                } else {
                    Some(pcts.iter().sum::<f64>() / pcts.len() as f64)
                };
                (
                    key,
                    TabStat {
                        count,
                        sampled: pcts.len(),
                        pct,
                    },
                )
            })
            .collect();

        if let Some(redis) = self.redis.as_ref() {
            let mut conn = redis.clone();
            if let Ok(json) = serde_json::to_string(&stats) {
                let _: redis::RedisResult<()> = conn
                    .set_ex(
                        &cache_key,
                        json,
                        crate::models::watchlist::GROUP_STATS_CACHE_TTL,
                    )
                    .await;
            }
        }

        Ok(stats)
    }

    /// The last known quotes of the given symbols — the fallback when the
    /// upstream could not be reached.
    ///
    /// The prices are stale, but an empty column is worse than a slightly
    /// old one; the response is flagged as `degraded` so the UI can say so.
    async fn last_known_quotes(
        &self,
        symbols: &[String],
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> HashMap<String, Quote> {
        let mut out = HashMap::new();
        let Some(conn) = redis else { return out };
        let keys: Vec<String> = symbols.iter().map(|s| last_known_quote_key(s)).collect();
        if let Ok(values) = conn.mget::<_, Vec<Option<String>>>(&keys).await {
            for (symbol, raw) in symbols.iter().zip(values.into_iter()) {
                if let Some(json) = raw {
                    if let Ok(q) = serde_json::from_str::<Quote>(&json) {
                        out.insert(symbol.clone(), q);
                    }
                }
            }
        }
        out
    }

    /// Resolve the quote of every watchlist row.
    ///
    /// Three layers, cheapest first:
    ///
    /// 1. the sampler's in-memory cache — fresh (3s) but only holds the
    ///    market's top movers;
    /// 2. Redis (`market:quote:{symbol}`) — quotes fetched on demand,
    ///    valid for [`ONDEMAND_QUOTE_TTL`] seconds;
    /// 3. one batched upstream call for whatever is still missing.
    ///
    /// Symbols the upstream does not know (delisted, wrong prefix) are
    /// simply absent from the map — the row then renders with `—` instead
    /// of failing the whole request.
    /// The ST flag of every instrument on the list.
    ///
    /// ★ ST 判定**只**认 `instrument_profile.is_st`（方案 §8.3.1）——
    ///   名字里带 ST 是过去的快照，改名与摘帽都会让它失真。
    ///   缺 profile 的票按「非 ST」处理（fail-open 于展示，不影响撮合：
    ///   撮合那侧的价格列来自 `daily_metrics`，由日更任务按同一规则算)。
    async fn load_st_flags(&self, items: &[WatchlistItem]) -> HashMap<String, bool> {
        let codes: Vec<String> = items.iter().map(|i| i.code.clone()).collect();
        if codes.is_empty() {
            return HashMap::new();
        }
        let rows: Vec<(String, bool)> =
            sqlx::query_as("SELECT code, is_st FROM instrument_profile WHERE code = ANY($1)")
                .bind(&codes)
                .fetch_all(self.db)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(err = %e, "loading the ST flags failed — assuming none");
                    Vec::new()
                });
        rows.into_iter().collect()
    }

    /// The local float shares (股) of every watchlist row — the denominator
    /// of the turnover rate.
    ///
    /// ★ 上游快照**既不带换手率也不带股本** —— 换手率只能由本地
    ///   `instrument_profile.float_shares` 推导（与市场看板同一口径：
    ///   `services/market.rs::apply_turnover_pct`）。
    ///   查不到就返回空表 ⇒ 换手率留空（界面显示「—」，不编数）。
    ///
    /// The map is keyed by **symbol** (`SH600519`) — the same key the
    /// quote map uses.
    async fn load_float_shares(&self, items: &[WatchlistItem]) -> HashMap<String, f64> {
        let codes: Vec<String> = items.iter().map(|i| i.code.clone()).collect();
        if codes.is_empty() {
            return HashMap::new();
        }
        let rows: Vec<(String, f64)> = match sqlx::query_as::<_, (String, f64)>(
            "SELECT code, float_shares::float8 FROM instrument_profile
             WHERE code = ANY($1) AND float_shares IS NOT NULL AND float_shares > 0",
        )
        .bind(&codes)
        .fetch_all(self.db)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(err = %e, "loading the float shares failed — the turnover stays empty");
                Vec::new()
            }
        };
        float_shares_by_symbol(items, rows)
    }

    async fn resolve_quotes(&self, items: &[WatchlistItem]) -> (HashMap<String, Quote>, bool) {
        let symbols: Vec<String> = items.iter().map(|i| i.symbol.clone()).collect();
        self.resolve_quotes_for(&symbols).await
    }

    /// Resolve the quote of every given symbol.
    ///
    /// Same three-layer lookup as [`Self::resolve_quotes`], but keyed by
    /// symbol alone so callers that do not need full rows (the group
    /// statistics) can reuse it.
    async fn resolve_quotes_for(&self, symbols: &[String]) -> (HashMap<String, Quote>, bool) {
        let mut out: HashMap<String, Quote> = HashMap::with_capacity(symbols.len());
        let mut missing: Vec<String> = Vec::new();

        for symbol in symbols {
            match self.quotes.get(symbol.as_str()) {
                Some(entry) => {
                    out.insert(symbol.clone(), entry.value().clone());
                }
                None => missing.push(symbol.clone()),
            }
        }
        if missing.is_empty() {
            return (out, false);
        }

        // 2) Redis — the on-demand quotes of the last few seconds.
        let mut redis = self.redis.clone();
        if let Some(conn) = redis.as_mut() {
            let keys: Vec<String> = missing.iter().map(|s| quote_cache_key(s)).collect();
            if let Ok(values) = conn.mget::<_, Vec<Option<String>>>(&keys).await {
                for (symbol, raw) in missing.iter().zip(values.into_iter()) {
                    if let Some(json) = raw {
                        if let Ok(q) = serde_json::from_str::<Quote>(&json) {
                            out.insert(symbol.clone(), q);
                        }
                    }
                }
            }
        }

        // 3) Upstream — one batched request for the remaining symbols.
        let still_missing: Vec<String> = missing
            .iter()
            .filter(|s| !out.contains_key(*s))
            .cloned()
            .collect();
        if still_missing.is_empty() {
            return (out, false);
        }

        let source = self.resolver.resolve(Dataset::Realtime).await;
        let degraded = match tokio::time::timeout(ONDEMAND_QUOTE_TIMEOUT, async {
            match source {
                Some(s) => s.quotes_batch(&still_missing).await,
                None => Ok(Vec::new()),
            }
        })
        .await
        {
            Ok(Ok(quotes)) => {
                for q in quotes {
                    if let Some(conn) = redis.as_mut() {
                        if let Ok(json) = serde_json::to_string(&q) {
                            let _: redis::RedisResult<()> = conn
                                .set_ex(quote_cache_key(&q.code), json.clone(), ONDEMAND_QUOTE_TTL)
                                .await;
                            // The last known quote outlives the fresh one —
                            // it is the fallback when the upstream is down.
                            let _: redis::RedisResult<()> = conn
                                .set_ex(last_known_quote_key(&q.code), json, LAST_KNOWN_QUOTE_TTL)
                                .await;
                        }
                    }
                    out.insert(q.code.clone(), q);
                }
                false
            }
            Ok(Err(e)) => {
                // A failed upstream must not break the endpoint — the rows
                // fall back to the last known price (flagged as degraded).
                tracing::warn!(err = %e, count = still_missing.len(), "watchlist: on-demand quote fetch failed");
                let stale = self.last_known_quotes(&still_missing, redis.as_mut()).await;
                let degraded = !stale.is_empty();
                out.extend(stale);
                degraded
            }
            Err(_) => {
                tracing::warn!(
                    count = still_missing.len(),
                    timeout_secs = ONDEMAND_QUOTE_TIMEOUT.as_secs(),
                    "watchlist: on-demand quote fetch timed out"
                );
                let stale = self.last_known_quotes(&still_missing, redis.as_mut()).await;
                let degraded = !stale.is_empty();
                out.extend(stale);
                degraded
            }
        };
        (out, degraded)
    }

    pub async fn add(
        &mut self,
        user_id: Uuid,
        input: CreateWatchlistInput,
    ) -> AppResult<WatchlistItem> {
        let code = input.code.trim().to_uppercase();
        if !crate::models::watchlist::is_valid_code(&code) {
            return Err(AppError::ValidationRequired);
        }
        if let Some(n) = &input.note {
            if n.chars().count() > 200 {
                return Err(AppError::ValidationRequired);
            }
        }

        // A stock can only be added once. The UPSERT below merges
        // `group_ids` for the "add to group" flow, but a plain add of an
        // already-present code is a user error — reject it instead of
        // silently re-adding.
        let already_present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM watchlist WHERE user_id = $1 AND code = $2)",
        )
        .bind(user_id)
        .bind(&code)
        .fetch_one(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist add exists check: {e}")))?;
        if already_present {
            return Err(AppError::ConflictAlreadyInWatchlist);
        }

        // 1) Look up name + asset type from the local dimension tables;
        //    fallback if missing.
        //
        // ★ `instrument_profile` 是日同步写的那张(数据源换成扶摇后它才是
        //   权威的), `stock_basic` 是老维表 —— 两张都要查。
        let (name, symbol, asset_type) = match sqlx::query_as::<_, (String, String, AssetType)>(
            "SELECT name, code AS symbol, asset_type FROM instrument_profile WHERE code = $1
             UNION ALL
             SELECT name, code AS symbol, asset_type FROM stock_basic WHERE code = $1
              AND code NOT IN (SELECT code FROM instrument_profile)",
        )
        .bind(&code)
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist add stock lookup: {e}")))?
        {
            Some((name, _code_in_db, at)) => {
                let sym = AssetType::default_symbol(&code);
                (name, sym, at)
            }
            None => {
                // 两张表都没有 —— fall back to symbol + inferred asset_type
                let sym = AssetType::default_symbol(&code);
                let at = AssetType::from_symbol(&sym);
                (code.clone(), sym, at)
            }
        };

        // 2) UPSERT (user_id, code) — merge group_ids, preserve note unless explicit
        let row: WatchlistItem = sqlx::query_as::<_, WatchlistItem>(
            "INSERT INTO watchlist (user_id, code, symbol, name, asset_type, group_ids, note, added_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now())
             ON CONFLICT (user_id, code) DO UPDATE SET
                group_ids = (
                    SELECT COALESCE(array_agg(DISTINCT v), '{}')
                    FROM unnest(EXCLUDED.group_ids || watchlist.group_ids) AS v
                ),
                note = COALESCE(EXCLUDED.note, watchlist.note),
                updated_at = now()
             RETURNING id, user_id, code, symbol, name, asset_type,
                       group_ids, note, starred, added_at, created_at, updated_at",
        )
        .bind(user_id)
        .bind(&code)
        .bind(&symbol)
        .bind(&name)
        .bind(asset_type)
        .bind(&input.group_ids)
        .bind(input.note.as_deref())
        .fetch_one(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist add insert: {e}")))?;

        self.invalidate_caches(user_id).await;
        Ok(row)
    }

    pub async fn add_batch(
        &mut self,
        user_id: Uuid,
        input: BatchCreateWatchlistInput,
    ) -> AppResult<WatchlistListResponse> {
        if input.codes.is_empty() {
            return Err(AppError::ValidationRequired);
        }
        if input.codes.len() > 200 {
            return Err(AppError::QuotaExceeded);
        }

        // 1) Normalize + dedupe
        let codes: Vec<String> = input
            .codes
            .iter()
            .map(|c| c.trim().to_uppercase())
            .filter(|c| crate::models::watchlist::is_valid_code(c))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if codes.is_empty() {
            return Err(AppError::ValidationRequired);
        }

        // 2) Batch lookup stock_basic; missing entries fall back to symbol + asset_type inference
        let mut tx = self
            .db
            .begin()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist batch_add tx begin: {e}")))?;
        for code in &codes {
            let symbol = AssetType::default_symbol(code);
            let asset_type = AssetType::from_symbol(&symbol);

            // Look up name (allow None fallback) —— 两张维表都要查。
            let name: Option<String> = sqlx::query_scalar(
                "SELECT name FROM instrument_profile WHERE code = $1
                     UNION ALL
                     SELECT name FROM stock_basic WHERE code = $1
                      AND code NOT IN (SELECT code FROM instrument_profile)",
            )
            .bind(code)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist batch_add lookup: {e}")))?;
            let name = name.unwrap_or_else(|| code.clone());

            sqlx::query(
                "INSERT INTO watchlist (user_id, code, symbol, name, asset_type, group_ids, added_at)
                 VALUES ($1, $2, $3, $4, $5, $6, now())
                 ON CONFLICT (user_id, code) DO UPDATE SET
                    group_ids = (
                        SELECT COALESCE(array_agg(DISTINCT v), '{}')
                        FROM unnest(EXCLUDED.group_ids || watchlist.group_ids) AS v
                    ),
                    updated_at = now()",
            )
            .bind(user_id)
            .bind(code)
            .bind(&symbol)
            .bind(&name)
            .bind(asset_type)
            .bind(&input.group_ids)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist batch_add insert: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist batch_add tx commit: {e}")))?;

        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn patch(
        &mut self,
        user_id: Uuid,
        id: Uuid,
        input: PatchWatchlistInput,
    ) -> AppResult<WatchlistItem> {
        if let Some(n) = &input.note {
            if n.chars().count() > 200 {
                return Err(AppError::ValidationRequired);
            }
        }
        // Partial update: note and starred are Option; None means "leave unchanged".
        // COALESCE preserves the existing value when the parameter is NULL.
        let row: Option<WatchlistItem> = sqlx::query_as::<_, WatchlistItem>(
            "UPDATE watchlist SET
                note    = COALESCE($2, note),
                starred = COALESCE($3, starred),
                updated_at = now()
             WHERE id = $1 AND user_id = $4
             RETURNING id, user_id, code, symbol, name, asset_type,
                       group_ids, note, starred, added_at, created_at, updated_at",
        )
        .bind(id)
        .bind(input.note.as_deref())
        .bind(input.starred)
        .bind(user_id)
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist patch: {e}")))?;
        let row = row.ok_or(AppError::ForbiddenNotOwner)?;

        self.invalidate_caches(user_id).await;
        Ok(row)
    }

    pub async fn remove(&mut self, user_id: Uuid, id: Uuid) -> AppResult<WatchlistListResponse> {
        let affected = sqlx::query("DELETE FROM watchlist WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user_id)
            .execute(self.db)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist remove: {e}")))?
            .rows_affected();
        if affected == 0 {
            return Err(AppError::ForbiddenNotOwner);
        }
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    /// Move a row to the top of the watchlist.
    ///
    /// The row is addressed by its bare ticker (`300285`) or its exchange
    /// symbol (`SZ300285`) — both spellings are accepted.
    pub async fn move_to_top(
        &mut self,
        user_id: Uuid,
        code: &str,
    ) -> AppResult<WatchlistListResponse> {
        let affected = sqlx::query(
            "UPDATE watchlist SET added_at = now(), updated_at = now()
             WHERE user_id = $1 AND (code = $2 OR symbol = $2)",
        )
        .bind(user_id)
        .bind(code)
        .execute(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist move_to_top: {e}")))?
        .rows_affected();
        if affected == 0 {
            return Err(AppError::NotFoundSymbol);
        }
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn clear_all(&mut self, user_id: Uuid) -> AppResult<WatchlistListResponse> {
        sqlx::query("DELETE FROM watchlist WHERE user_id = $1")
            .bind(user_id)
            .execute(self.db)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist clear_all: {e}")))?;
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn add_to_group(
        &mut self,
        user_id: Uuid,
        gid: Uuid,
        symbol: &str,
    ) -> AppResult<WatchlistListResponse> {
        // Verify group exists and belongs to user
        let group_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM watchlist_group WHERE id = $1 AND user_id = $2)",
        )
        .bind(gid)
        .bind(user_id)
        .fetch_one(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist add_to_group check: {e}")))?;
        if !group_exists {
            return Err(AppError::NotFoundGroup);
        }

        let affected = sqlx::query(
            "UPDATE watchlist SET
                group_ids = (
                    SELECT COALESCE(array_agg(DISTINCT v), '{}')
                    FROM unnest(group_ids || ARRAY[$2]::uuid[]) AS v
                ),
                updated_at = now()
             WHERE user_id = $1 AND symbol = $3",
        )
        .bind(user_id)
        .bind(gid)
        .bind(symbol)
        .execute(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist add_to_group: {e}")))?
        .rows_affected();
        if affected == 0 {
            return Err(AppError::NotFoundSymbol);
        }
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn remove_from_group(
        &mut self,
        user_id: Uuid,
        gid: Uuid,
        symbol: &str,
    ) -> AppResult<WatchlistListResponse> {
        let affected = sqlx::query(
            "UPDATE watchlist SET
                group_ids = array_remove(group_ids, $2),
                updated_at = now()
             WHERE user_id = $1 AND symbol = $3 AND $2 = ANY(group_ids)",
        )
        .bind(user_id)
        .bind(gid)
        .bind(symbol)
        .execute(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist remove_from_group: {e}")))?
        .rows_affected();
        if affected == 0 {
            // Symbol not in this group (or group absent for this user)
            return Err(AppError::NotFoundGroup);
        }
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    /// Internal helper: returns the current user's full list (items + groups +
    /// total). Used as the return path of every write endpoint so the
    /// frontend can immediately reflect the new state via `setQueryData`.
    pub async fn list_all(&self, user_id: Uuid) -> AppResult<WatchlistListResponse> {
        let items: Vec<WatchlistItem> = sqlx::query_as::<_, WatchlistItem>(
            "SELECT id, user_id, code, symbol, name, asset_type,
                    group_ids, note, starred, added_at, created_at, updated_at
             FROM watchlist
             WHERE user_id = $1
             ORDER BY added_at DESC, id DESC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist list_all: {e}")))?;
        let total = items.len() as i64;
        let groups = self.list_groups_with_counts(user_id).await?;
        Ok(WatchlistListResponse {
            items,
            groups,
            total,
        })
    }

    pub async fn list_groups(&self, user_id: Uuid) -> AppResult<Vec<WatchlistGroup>> {
        let rows: Vec<WatchlistGroup> = sqlx::query_as::<_, WatchlistGroup>(
            "SELECT id, user_id, name, color, sort, 0::bigint AS count,
                    created_at, updated_at
             FROM watchlist_group
             WHERE user_id = $1
             ORDER BY sort ASC, name ASC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist list_groups: {e}")))?;
        Ok(rows)
    }

    /// Group list with `count` filled via a single LEFT JOIN unnest(group_ids)
    /// aggregation. With multi-group coexistence, the same symbol is counted
    /// into every group it belongs to.
    pub async fn list_groups_with_counts(&self, user_id: Uuid) -> AppResult<Vec<WatchlistGroup>> {
        let rows: Vec<WatchlistGroup> = sqlx::query_as::<_, WatchlistGroup>(
            "SELECT g.id, g.user_id, g.name, g.color, g.sort,
                    COALESCE(c.cnt, 0) AS count,
                    g.created_at, g.updated_at
             FROM watchlist_group g
             LEFT JOIN (
                 SELECT unnest(group_ids) AS gid, COUNT(*)::bigint AS cnt
                 FROM watchlist
                 WHERE user_id = $1
                 GROUP BY gid
             ) c ON c.gid = g.id
             WHERE g.user_id = $1
             ORDER BY g.sort ASC, g.name ASC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist list_groups_with_counts: {e}")))?;
        Ok(rows)
    }

    pub async fn create_group(
        &mut self,
        user_id: Uuid,
        input: CreateGroupInput,
    ) -> AppResult<WatchlistGroup> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::ValidationRequired);
        }
        if !crate::models::watchlist::is_valid_color(input.color.as_deref()) {
            return Err(AppError::ValidationRequired);
        }

        // sort = max(sort) + 1; empty table → 0
        let max_sort: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sort), -1) FROM watchlist_group WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_one(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist create_group max: {e}")))?;

        let row: WatchlistGroup = sqlx::query_as::<_, WatchlistGroup>(
            "INSERT INTO watchlist_group (user_id, name, color, sort)
             VALUES ($1, $2, $3, $4)
             RETURNING id, user_id, name, color, sort, 0::bigint AS count,
                       created_at, updated_at",
        )
        .bind(user_id)
        .bind(name)
        .bind(input.color.as_deref())
        .bind(max_sort + 1)
        .fetch_one(self.db)
        .await
        .map_err(
            |e| match e.as_database_error().and_then(|d| d.code()).as_deref() {
                // 23505 = unique_violation on (user_id, name) UNIQUE constraint
                Some("23505") => AppError::ConflictDuplicate,
                _ => AppError::Internal(format!("watchlist create_group insert: {e}")),
            },
        )?;

        self.invalidate_caches(user_id).await;
        Ok(row)
    }

    pub async fn patch_group(
        &mut self,
        user_id: Uuid,
        gid: Uuid,
        input: PatchGroupInput,
    ) -> AppResult<WatchlistGroup> {
        if let Some(n) = &input.name {
            if n.trim().is_empty() || n.chars().count() > 64 {
                return Err(AppError::ValidationRequired);
            }
        }
        if !crate::models::watchlist::is_valid_color(input.color.as_deref()) {
            return Err(AppError::ValidationRequired);
        }

        let row: Option<WatchlistGroup> = sqlx::query_as::<_, WatchlistGroup>(
            "UPDATE watchlist_group SET
                name = COALESCE($2, name),
                color = COALESCE($3, color),
                updated_at = now()
             WHERE id = $1 AND user_id = $4
             RETURNING id, user_id, name, color, sort, 0::bigint AS count,
                       created_at, updated_at",
        )
        .bind(gid)
        .bind(input.name.as_deref())
        .bind(input.color.as_deref())
        .bind(user_id)
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist patch_group: {e}")))?;
        let row = row.ok_or(AppError::NotFoundGroup)?;

        self.invalidate_caches(user_id).await;
        Ok(row)
    }

    pub async fn delete_group(
        &mut self,
        user_id: Uuid,
        gid: Uuid,
    ) -> AppResult<WatchlistListResponse> {
        let mut tx = self
            .db
            .begin()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist delete_group tx: {e}")))?;
        // 1) Remove the gid from every watchlist.group_ids (stocks degrade to ungrouped)
        sqlx::query(
            "UPDATE watchlist SET
                group_ids = array_remove(group_ids, $2),
                updated_at = now()
             WHERE user_id = $1 AND $2 = ANY(group_ids)",
        )
        .bind(user_id)
        .bind(gid)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist delete_group array_remove: {e}")))?;
        // 2) Delete the group row
        let affected = sqlx::query("DELETE FROM watchlist_group WHERE id = $1 AND user_id = $2")
            .bind(gid)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist delete_group delete: {e}")))?
            .rows_affected();
        if affected == 0 {
            tx.rollback().await.ok();
            return Err(AppError::NotFoundGroup);
        }
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist delete_group commit: {e}")))?;

        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn clear_group(
        &mut self,
        user_id: Uuid,
        gid: Uuid,
    ) -> AppResult<WatchlistListResponse> {
        let affected = sqlx::query(
            "UPDATE watchlist SET
                group_ids = array_remove(group_ids, $2),
                updated_at = now()
             WHERE user_id = $1 AND $2 = ANY(group_ids)",
        )
        .bind(user_id)
        .bind(gid)
        .execute(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist clear_group: {e}")))?
        .rows_affected();
        if affected == 0 {
            return Err(AppError::NotFoundGroup);
        }
        self.invalidate_caches(user_id).await;
        self.list_all(user_id).await
    }

    pub async fn reorder_groups(
        &mut self,
        user_id: Uuid,
        input: ReorderGroupsInput,
    ) -> AppResult<()> {
        if input.ordered_ids.is_empty() {
            return Err(AppError::ValidationRequired);
        }
        let mut tx = self
            .db
            .begin()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist reorder_groups tx: {e}")))?;
        for (idx, id) in input.ordered_ids.iter().enumerate() {
            sqlx::query(
                "UPDATE watchlist_group SET sort = $2, updated_at = now()
                 WHERE id = $1 AND user_id = $3",
            )
            .bind(id)
            .bind(idx as i32)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist reorder_groups: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("watchlist reorder_groups commit: {e}")))?;
        self.invalidate_caches(user_id).await;
        Ok(())
    }

    pub async fn import_image(
        &self,
        _user_id: Uuid,
        _images: Vec<bytes::Bytes>,
    ) -> AppResult<crate::models::watchlist::ImportResult> {
        Err(AppError::Internal(
            "watchlist: import_image implemented via import-image route (stub)".into(),
        ))
    }

    pub async fn import_csv(
        &self,
        _user_id: Uuid,
        _bytes: bytes::Bytes,
    ) -> AppResult<crate::models::watchlist::ImportResult> {
        Err(AppError::Internal(
            "watchlist: import_csv implemented via import-csv route (stub)".into(),
        ))
    }

    pub async fn import_codes(
        &self,
        _user_id: Uuid,
        _text: &str,
    ) -> AppResult<crate::models::watchlist::ImportResult> {
        Err(AppError::Internal(
            "watchlist: import_codes implemented via import-codes route (stub)".into(),
        ))
    }

    pub async fn ocr_status(&self) -> crate::models::watchlist::OcrStatus {
        crate::models::watchlist::OcrStatus {
            available: vec![],
            recommended: "stub".into(),
        }
    }

    /// Invalidate Redis caches:
    ///   - `watchlist:list:{user_id}` — single key
    ///   - `watchlist:enriched:{user_id}:*` — SCAN + DEL all group/ext combinations
    /// Fail-open: Redis errors never block the write response.
    async fn invalidate_caches(&mut self, user_id: Uuid) {
        if let Some(redis) = self.redis.as_mut() {
            let list_key = crate::models::watchlist::list_cache_key(user_id);
            let _: redis::RedisResult<()> = redis.del(&list_key).await;

            // SCAN watchlist:enriched:{user_id}:* then batch DEL
            let pattern = format!("watchlist:enriched:{user_id}:*");
            let mut cursor: u64 = 0;
            let mut to_delete: Vec<String> = Vec::new();
            loop {
                let scan: redis::RedisResult<(u64, Vec<String>)> = redis::cmd("SCAN")
                    .arg(cursor)
                    .arg("MATCH")
                    .arg(&pattern)
                    .arg("COUNT")
                    .arg(100)
                    .query_async(redis)
                    .await;
                match scan {
                    Ok((next, keys)) => {
                        cursor = next;
                        to_delete.extend(keys);
                        if cursor == 0 {
                            break;
                        }
                    }
                    Err(_) => break, // fail-open
                }
            }
            if !to_delete.is_empty() {
                let _: redis::RedisResult<()> = redis.del(to_delete).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Pure functions (no DB / IO) — independently unit-testable
// ---------------------------------------------------------------------------

/// Today's date in Beijing time (business day).
pub fn today_bj() -> NaiveDate {
    let now = Utc::now();
    now.with_timezone(&crate::models::market::CST).date_naive()
}

/// Compute SymbolMetrics. This first version only performs static inference:
///   - `limit_up_price` per the board rule (方案 §8.3.1 的唯一权威)
///   - `consecutive_limit_ups` defaults to 0 (filled later by a rolling-window job)
///   - `change_speed` defaults to None (filled later by a 1m rolling window)
///
/// ★ `is_st` 来自 `instrument_profile.is_st` —— **不从股票名称推断**。
///   名称只是过去的快照，改名与摘帽都会让它失真。
pub fn compute_metrics(
    symbol: &str,
    is_st: bool,
    trade_date: NaiveDate,
    quote: Option<&Quote>,
) -> SymbolMetrics {
    SymbolMetrics {
        consecutive_limit_ups: 0,
        limit_up_price: SymbolMetrics::compute_limit_up_price(
            symbol,
            is_st,
            trade_date,
            quote.map(|q| q.prev_close),
        ),
        change_speed: None,
    }
}

/// Assemble a single `EnrichedRow` (pure function, easy to unit-test).
///
/// Price semantics:
///   `price = rt_price ?? close`, `pct = rt_pct ?? change_pct`,
///   `change = rt_price - close`, `pct_since_added` uses Beijing-time day boundary.
///
/// Unit semantics:
///   `rt_pct` / `change_pct` are decimal fractions (0.0424 = +4.24%), while
///   `turnover_pct` is a percentage number (5.74 = 5.74%). The quote's
///   `change_pct` is a percentage number, so it is scaled down here.
/// Map the float shares onto the watchlist rows' symbols.
///
/// Pure function — the DB hands out bare codes (600519) while the quote
/// map is keyed by symbol (SH600519). Rows without a share are simply
/// absent, so their turnover stays empty.
pub fn float_shares_by_symbol(
    items: &[WatchlistItem],
    rows: Vec<(String, f64)>,
) -> HashMap<String, f64> {
    let by_code: HashMap<String, f64> = rows.into_iter().collect();
    items
        .iter()
        .filter_map(|item| {
            by_code
                .get(&item.code)
                .map(|shares| (item.symbol.clone(), *shares))
        })
        .collect()
}

pub fn build_enriched_row(
    item: &WatchlistItem,
    quote: Option<&Quote>,
    metrics: &SymbolMetrics,
    as_of: NaiveDate,
) -> EnrichedRow {
    let rt_price = quote.map(|q| q.price);
    let rt_pct = Some(quote.map(|q| q.change_pct / 100.0).unwrap_or(0.0));
    let close = quote.map(|q| q.prev_close).or_else(|| rt_price);
    let change = match (rt_price, close) {
        (Some(p), Some(c)) => Some(p - c),
        _ => None,
    };
    let change_pct = rt_pct.or_else(|| quote.map(|q| q.change_pct / 100.0));
    let pct_since_added = compute_pct_since_added(rt_price, close, item.added_at, as_of);

    EnrichedRow {
        id: item.id,
        code: item.code.clone(),
        symbol: item.symbol.clone(),
        name: item.name.clone(),
        asset_type: item.asset_type,
        group_ids: item.group_ids.clone(),
        note: item.note.clone(),
        starred: item.starred,
        added_at: item.added_at,
        rt_price,
        rt_pct: rt_pct.filter(|v| quote.is_some()),
        close,
        change,
        change_pct: change_pct.filter(|_| quote.is_some()),
        turnover_pct: quote.and_then(|q| q.turnover_pct),
        // volume_ratio: Quote has no such field yet; left as None.
        volume_ratio: None,
        change_speed: metrics.change_speed,
        consecutive_limit_ups: metrics.consecutive_limit_ups,
        limit_up_price: metrics.limit_up_price,
        pct_since_added,
        as_of,
        rsi_14: None,
        momentum_60d: None,
        signals: Vec::new(),
        ext: Default::default(),
    }
}

/// Pct change since added to watchlist:
///   `(rt_price ?? close) / price_at_added_at - 1`
/// Beijing-time day boundary: when `added_at`'s Beijing date equals `as_of`,
/// compute against today's `close`; cross-day additions have no historical
/// price baseline yet and return `None`.
pub fn compute_pct_since_added(
    rt_price: Option<f64>,
    close: Option<f64>,
    added_at: chrono::DateTime<Utc>,
    as_of: NaiveDate,
) -> Option<f64> {
    let price = rt_price.or(close)?;
    if price <= 0.0 {
        return None;
    }
    // First version: approximate using today's rt_price vs same-day close.
    let added_bj_date = added_at
        .with_timezone(&crate::models::market::CST)
        .date_naive();
    if added_bj_date == as_of {
        // Same-day add: compute against today's close.
        close.map(|c| if c > 0.0 { price / c - 1.0 } else { 0.0 })
    } else {
        // Cross-day add: no historical price baseline available yet.
        None
    }
}

/// Per-tab member count and equal-weight average change.
///
/// Computed over the *unfiltered* row set so the group bar can show a
/// figure for every tab regardless of which group is selected. A stock
/// that belongs to several groups counts into each of them; only stocks
/// without any group count as `ungrouped`.
///
/// The average is the arithmetic mean of the members' change figures —
/// equal weight, so a 10% mover counts as much as a 0.1% one.
pub fn compute_tab_stats(rows: &[EnrichedRow]) -> HashMap<String, TabStat> {
    /// Accumulator: the change figures of one tab.
    #[derive(Default)]
    struct Bucket {
        count: usize,
        pcts: Vec<f64>,
    }

    let mut buckets: HashMap<String, Bucket> = HashMap::new();

    for row in rows {
        // `rt_pct` is the live change; `change_pct` is the close-based
        // fallback for symbols the sampler has not picked up yet.
        let pct = row.rt_pct.or(row.change_pct);
        let mut push = |key: &str, pct: Option<f64>| {
            let b = buckets.entry(key.to_string()).or_default();
            b.count += 1;
            if let Some(p) = pct.filter(|v| v.is_finite()) {
                b.pcts.push(p);
            }
        };

        push("all", pct);
        if row.group_ids.is_empty() {
            push("ungrouped", pct);
        } else {
            for gid in &row.group_ids {
                push(&gid.to_string(), pct);
            }
        }
    }

    buckets
        .into_iter()
        .map(|(key, b)| {
            let pct = if b.pcts.is_empty() {
                None
            } else {
                Some(b.pcts.iter().sum::<f64>() / b.pcts.len() as f64)
            };
            (
                key,
                TabStat {
                    count: b.count,
                    sampled: b.pcts.len(),
                    pct,
                },
            )
        })
        .collect()
}

/// Application-layer group filter (in-memory; enriched rows are already JOINed).
///
/// - `None` or `"all"` → return all
/// - `"ungrouped"` → only rows where `group_ids.is_empty()`
/// - `<uuid>` → only rows where `group_ids.contains(&uuid)`; parse failure falls back to all
pub fn apply_group_filter(rows: Vec<EnrichedRow>, group: Option<&str>) -> Vec<EnrichedRow> {
    match group {
        None | Some("all") | Some("") => rows,
        Some("ungrouped") => rows
            .into_iter()
            .filter(|r| r.group_ids.is_empty())
            .collect(),
        Some(gid_str) => match Uuid::parse_str(gid_str) {
            Ok(gid) => rows
                .into_iter()
                .filter(|r| r.group_ids.contains(&gid))
                .collect(),
            Err(_) => rows,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    fn make_item(symbol: &str, name: &str, code: &str, groups: Vec<Uuid>) -> WatchlistItem {
        WatchlistItem {
            id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            code: code.into(),
            symbol: symbol.into(),
            name: name.into(),
            asset_type: AssetType::from_symbol(symbol),
            group_ids: groups,
            note: None,
            starred: false,
            added_at: Utc.with_ymd_and_hms(2026, 9, 30, 8, 0, 0).unwrap(),
            created_at: Utc.with_ymd_and_hms(2026, 9, 30, 8, 0, 0).unwrap(),
            updated_at: Utc.with_ymd_and_hms(2026, 9, 30, 8, 0, 0).unwrap(),
        }
    }

    /// `change_pct` and `turnover_pct` follow the quote's convention:
    /// percentage numbers (1.23 = +1.23%).
    fn make_quote(price: f64, prev_close: f64, change_pct: f64) -> Quote {
        Quote {
            code: "SH600519".into(),
            name: "贵州茅台".into(),
            price,
            change: price - prev_close,
            change_pct,
            open: prev_close,
            prev_close,
            high: price,
            low: price,
            volume: 0,
            amount: 0.0,
            turnover_pct: Some(0.45),
            pe_ttm: None,
            pb: None,
            timestamp: chrono::Utc::now().into(),
        }
    }

    // ─── apply_group_filter ────────────────────────────────────────────

    // ─── 换手率：上游不给 ⇒ 用本地流通股本推导 ─────────────────────────

    /// ★ 上游快照（扶摇 / TickFlow）**既不带换手率也不带股本** —— 换手率
    ///   只能由本地 `instrument_profile.float_shares` 推导（与市场看板
    ///   同一口径）。少了这一步，自选股的换手率永远是「—」。
    #[test]
    fn the_float_shares_are_keyed_by_symbol() {
        let items = vec![
            make_item("SH600519", "贵州茅台", "600519", vec![]),
            make_item("SZ000001", "平安银行", "000001", vec![]),
        ];
        let rows = vec![("600519".to_string(), 10_000_000.0_f64)];
        let map = float_shares_by_symbol(&items, rows);
        assert_eq!(map.get("SH600519"), Some(&10_000_000.0));
        // 没有股本的那只**不在表里** ⇒ 换手率留空（不编数）。
        assert!(!map.contains_key("SZ000001"));
    }

    #[test]
    fn the_turnover_is_derived_from_the_local_float_shares() {
        let item = make_item("SH600519", "贵州茅台", "600519", vec![]);
        let mut quote = make_quote(30.0, 29.0, 3.4);
        quote.turnover_pct = None; // 上游没给
        quote.volume = 1000; // 1000 手
        let shares = float_shares_by_symbol(
            std::slice::from_ref(&item),
            vec![("600519".to_string(), 10_000_000.0_f64)],
        );
        derive_turnover_pct(&mut quote, shares.get("SH600519").copied());
        let row = build_enriched_row(
            &item,
            Some(&quote),
            &SymbolMetrics::default(),
            today_bj(),
        );
        // 1000 手 / 1000 万股 ⇒ 1%。
        let pct = row.turnover_pct.expect("turnover");
        assert!((pct - 1.0).abs() < 1e-9);
    }

    #[test]
    fn group_filter_none_returns_all() {
        let items = vec![build_enriched_row(
            &make_item("SH600519", "贵州茅台", "600519", vec![]),
            None,
            &SymbolMetrics::default(),
            today_bj(),
        )];
        assert_eq!(apply_group_filter(items.clone(), None).len(), 1);
        assert_eq!(apply_group_filter(items.clone(), Some("all")).len(), 1);
        assert_eq!(apply_group_filter(items, Some("")).len(), 1);
    }

    #[test]
    fn group_filter_ungrouped_only_no_groups() {
        let g1 = Uuid::new_v4();
        let g2 = Uuid::new_v4();
        let rows = vec![
            build_enriched_row(
                &make_item("SH600519", "贵州茅台", "600519", vec![]),
                None,
                &SymbolMetrics::default(),
                today_bj(),
            ),
            build_enriched_row(
                &make_item("SZ000001", "平安银行", "000001", vec![g1]),
                None,
                &SymbolMetrics::default(),
                today_bj(),
            ),
            build_enriched_row(
                &make_item("SH600036", "招商银行", "600036", vec![g2]),
                None,
                &SymbolMetrics::default(),
                today_bj(),
            ),
        ];
        let ungrouped = apply_group_filter(rows, Some("ungrouped"));
        assert_eq!(ungrouped.len(), 1);
        assert_eq!(ungrouped[0].code, "600519");
    }

    #[test]
    fn group_filter_uuid_matches() {
        let g1 = Uuid::new_v4();
        let g2 = Uuid::new_v4();
        let rows = vec![
            build_enriched_row(
                &make_item("SH600519", "贵州茅台", "600519", vec![g1]),
                None,
                &SymbolMetrics::default(),
                today_bj(),
            ),
            build_enriched_row(
                &make_item("SZ000001", "平安银行", "000001", vec![g2]),
                None,
                &SymbolMetrics::default(),
                today_bj(),
            ),
        ];
        let filtered = apply_group_filter(rows, Some(&g1.to_string()));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].code, "600519");
    }

    #[test]
    fn group_filter_multigroup_contains() {
        let g1 = Uuid::new_v4();
        let g2 = Uuid::new_v4();
        // Same stock present in two groups
        let rows = vec![build_enriched_row(
            &make_item("SH600519", "贵州茅台", "600519", vec![g1, g2]),
            None,
            &SymbolMetrics::default(),
            today_bj(),
        )];
        // Filter by g1 → matches
        assert_eq!(
            apply_group_filter(rows.clone(), Some(&g1.to_string())).len(),
            1
        );
        // Filter by g2 → matches (multi-group coexistence)
        assert_eq!(
            apply_group_filter(rows.clone(), Some(&g2.to_string())).len(),
            1
        );
    }

    #[test]
    fn group_filter_invalid_uuid_falls_back_to_all() {
        let rows = vec![build_enriched_row(
            &make_item("SH600519", "贵州茅台", "600519", vec![]),
            None,
            &SymbolMetrics::default(),
            today_bj(),
        )];
        // Invalid UUID → no error, returns all
        assert_eq!(apply_group_filter(rows, Some("not-a-uuid")).len(), 1);
    }

    // ─── build_enriched_row ────────────────────────────────────────────

    #[test]
    fn build_enriched_row_with_quote_prefers_realtime() {
        let item = make_item("SH600519", "贵州茅台", "600519", vec![]);
        let quote = make_quote(1680.5, 1660.0, 1.23);
        let metrics = SymbolMetrics {
            limit_up_price: Some(1826.0),
            ..Default::default()
        };
        let row = build_enriched_row(&item, Some(&quote), &metrics, today_bj());
        assert_eq!(row.rt_price, Some(1680.5));
        // The quote's +1.23% is exposed as the decimal fraction 0.0123.
        assert_eq!(row.rt_pct, Some(0.0123));
        assert_eq!(row.close, Some(1660.0));
        assert_eq!(row.change, Some(20.5));
        assert_eq!(row.turnover_pct, Some(0.45));
        assert_eq!(row.limit_up_price, Some(1826.0));
        assert_eq!(row.asset_type, AssetType::Stock);
    }

    #[test]
    fn build_enriched_row_without_quote_uses_close_fallback() {
        let item = make_item("SH600519", "贵州茅台", "600519", vec![]);
        let metrics = SymbolMetrics::default();
        let row = build_enriched_row(&item, None, &metrics, today_bj());
        assert_eq!(row.rt_price, None);
        assert_eq!(row.rt_pct, None);
        assert_eq!(row.close, None);
        assert_eq!(row.change, None);
        assert_eq!(row.turnover_pct, None);
        assert_eq!(row.limit_up_price, None);
    }

    #[test]
    fn build_enriched_row_preserves_groups_and_note() {
        let g1 = Uuid::new_v4();
        let g2 = Uuid::new_v4();
        let mut item = make_item("SH600519", "贵州茅台", "600519", vec![g1, g2]);
        item.note = Some("长期持有".into());
        item.starred = true;
        let row = build_enriched_row(&item, None, &SymbolMetrics::default(), today_bj());
        assert_eq!(row.group_ids, vec![g1, g2]);
        assert_eq!(row.note, Some("长期持有".into()));
        assert!(row.starred);
    }

    // ─── compute_pct_since_added ───────────────────────────────────────

    #[test]
    fn pct_since_added_same_day_uses_close() {
        let now = Utc::now();
        let added_at = now; // same-day add
        let p = compute_pct_since_added(Some(110.0), Some(100.0), added_at, today_bj());
        assert!(p.is_some());
        assert!((p.unwrap() - 0.10).abs() < 0.001); // +10%
    }

    #[test]
    fn pct_since_added_cross_day_returns_none() {
        // Cross-day add: no historical price baseline → None
        let added = Utc.with_ymd_and_hms(2026, 9, 1, 8, 0, 0).unwrap();
        let as_of = NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
        assert_eq!(
            compute_pct_since_added(Some(110.0), Some(100.0), added, as_of),
            None
        );
    }

    #[test]
    fn pct_since_added_zero_price_returns_none() {
        let now = Utc::now();
        assert_eq!(
            compute_pct_since_added(Some(0.0), Some(0.0), now, today_bj()),
            None
        );
        assert_eq!(compute_pct_since_added(None, None, now, today_bj()), None);
    }

    // ─── compute_metrics ───────────────────────────────────────────────

    #[test]
    fn compute_metrics_main_board_limit_up() {
        let q = make_quote(1680.5, 1660.0, 0.0123);
        let m = compute_metrics("SH600519", false, today_bj(), Some(&q));
        assert_eq!(m.limit_up_price, Some(1826.0));
        assert_eq!(m.consecutive_limit_ups, 0); // filled by background job
        assert_eq!(m.change_speed, None); // filled by 1m rolling window
    }

    #[test]
    fn compute_metrics_etf_returns_none_limit() {
        let q = make_quote(1.0, 1.0, 0.0);
        let m = compute_metrics("SH510170", false, today_bj(), Some(&q));
        assert_eq!(m.limit_up_price, None);
    }

    #[test]
    fn compute_metrics_st_comes_from_the_flag() {
        // ★ ST 由 `is_st` 标志决定 —— 名称不再有任何分量（方案 §8.3.1）。
        let q = make_quote(10.5, 10.0, 0.05);
        let day = chrono::NaiveDate::from_ymd_opt(2026, 7, 3).unwrap();
        let flagged = compute_metrics("SH600519", true, day, Some(&q));
        assert_eq!(flagged.limit_up_price, Some(10.5)); // 10 * 1.05 = 10.5
                                                        // 名称带 ST 但标志位为 false → 普通主板 ±10%
        let named = compute_metrics("SH600519", false, day, Some(&q));
        assert_eq!(named.limit_up_price, Some(11.0));
    }

    // ─── compute_tab_stats ──────────────────────────────────────────

    /// Build an enriched row carrying only the fields `compute_tab_stats`
    /// reads: `group_ids` and the change figures.
    fn stat_row(
        code: &str,
        groups: Vec<Uuid>,
        rt_pct: Option<f64>,
        change_pct: Option<f64>,
    ) -> EnrichedRow {
        let mut row = build_enriched_row(
            &make_item(&format!("SH{code}"), "测试", code, groups),
            None,
            &compute_metrics(&format!("SH{code}"), false, today_bj(), None),
            today_bj(),
        );
        row.rt_pct = rt_pct;
        row.change_pct = change_pct;
        row
    }

    #[test]
    fn tab_stats_all_counts_every_row() {
        let rows = vec![
            stat_row("600519", vec![], Some(0.01), None),
            stat_row("000001", vec![], Some(-0.02), None),
        ];
        let stats = compute_tab_stats(&rows);
        let all = stats.get("all").unwrap();
        assert_eq!(all.count, 2);
        assert_eq!(all.sampled, 2);
        // Equal-weight mean of +1% and −2% → −0.5%.
        assert!((all.pct.unwrap() - (-0.005)).abs() < 1e-9);
    }

    #[test]
    fn tab_stats_ungrouped_only_counts_group_less_rows() {
        let gid = Uuid::new_v4();
        let rows = vec![
            stat_row("600519", vec![], Some(0.01), None),
            stat_row("000001", vec![gid], Some(-0.02), None),
        ];
        let stats = compute_tab_stats(&rows);
        assert_eq!(stats.get("ungrouped").unwrap().count, 1);
        assert_eq!(stats.get(&gid.to_string()).unwrap().count, 1);
        // "all" still counts both rows.
        assert_eq!(stats.get("all").unwrap().count, 2);
    }

    #[test]
    fn tab_stats_multi_group_row_counts_into_each_group() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let rows = vec![stat_row("600519", vec![a, b], Some(0.03), None)];
        let stats = compute_tab_stats(&rows);
        assert_eq!(stats.get(&a.to_string()).unwrap().count, 1);
        assert_eq!(stats.get(&b.to_string()).unwrap().count, 1);
        assert!(!stats.contains_key("ungrouped"));
    }

    #[test]
    fn tab_stats_fall_back_to_change_pct() {
        let rows = vec![stat_row("600519", vec![], None, Some(0.04))];
        let stats = compute_tab_stats(&rows);
        let all = stats.get("all").unwrap();
        assert_eq!(all.sampled, 1);
        assert!((all.pct.unwrap() - 0.04).abs() < 1e-9);
    }

    #[test]
    fn tab_stats_row_without_change_is_counted_but_not_sampled() {
        let rows = vec![stat_row("600519", vec![], None, None)];
        let stats = compute_tab_stats(&rows);
        let all = stats.get("all").unwrap();
        assert_eq!(all.count, 1);
        assert_eq!(all.sampled, 0);
        assert_eq!(all.pct, None);
    }

    #[test]
    fn tab_stats_empty_rows_yields_empty_map() {
        assert!(compute_tab_stats(&[]).is_empty());
    }
}
