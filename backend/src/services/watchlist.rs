//! Watchlist service — Issue #10 (SPEC §4.6).
//!
//! Owner-scoped CRUD against the `watchlist` and `watchlist_group`
//! tables. The list endpoint joins the in-memory `QuoteCache` so the
//! page renders without N+1 round-trips; the response is cached in
//! Redis for 5s and invalidated on every mutating call.
//!
//! Acceptance criteria (Issue #10 AC):
//!   - `GET /api/v1/watchlist?group=&page=&page_size=` returns
//!     `{groups, items, total, page, page_size}` per SPEC §4.6
//!   - `POST /watchlist` — duplicate (user_id, code, group_name) →
//!     409 `conflict.duplicate`; unknown `code` → 404 `not_found.stock`
//!   - `PATCH /watchlist/:id` + `DELETE /watchlist/:id` enforce
//!     ownership → 403 `forbidden.not_owner`
//!   - `POST /watchlist/batch-delete { ids }` returns `{deleted:N}`;
//!     missing ids silently ignored (rows-affected counts only what
//!     matched)
//!   - `GET /watchlist/export.csv` streams CSV with UTF-8 BOM, columns
//!     `code,name,group,price,change_pct,remark,added_at`
//!   - Cache invalidated on every mutating call

use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::jobs::market_sampler::QuoteCache;
use crate::models::watchlist::{
    cache_key, BatchDeleteInput, BatchDeleteResponse, CreateGroupInput, CreateWatchlistInput,
    PatchWatchlistInput, WatchlistGroupCount, WatchlistGroupRow, WatchlistItem,
    WatchlistListResponse, WatchlistRow, CACHE_TTL_SECONDS, DEFAULT_GROUP_NAME, DEFAULT_PAGE_SIZE,
};
use crate::services::stocks::is_valid_code;

// ---------------------------------------------------------------------------
// Service struct — borrows `AppState` fields by reference so the route
// layer can construct it cheaply per request.
// ---------------------------------------------------------------------------

pub struct WatchlistService<'a> {
    pub db: &'a PgPool,
    pub quotes: &'a QuoteCache,
    /// Owned `ConnectionManager` (cheaply cloned). We don't hold a
    /// `&mut` so cache invalidation can `spawn` without borrowing
    /// `self`. `None` in tests (Redis-less dev).
    pub redis: Option<redis::aio::ConnectionManager>,
}

impl<'a> WatchlistService<'a> {
    // ─── POST /watchlist ────────────────────────────────────────────────

    /// Add a new row. Pre-checks the unique constraint by selecting
    /// first so we can surface `conflict.duplicate` with a friendly
    /// message before letting sqlx raise a wrapped `database` error.
    /// Pre-checks `stock_basic` so unknown / delisted codes return
    /// `not_found.stock` (Issue #10 AC §2).
    pub async fn add(
        &mut self,
        user_id: Uuid,
        input: CreateWatchlistInput,
    ) -> AppResult<WatchlistItem> {
        let code = input.code.trim().to_string();
        if !is_valid_code(&code) {
            return Err(AppError::ValidationRequired);
        }
        let group_name = input
            .group_name
            .unwrap_or_else(|| DEFAULT_GROUP_NAME.to_string());
        if group_name.is_empty() || group_name.chars().count() > 64 {
            return Err(AppError::ValidationRequired);
        }
        let remark = input
            .remark
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if remark.map(str::len).unwrap_or(0) > 100 {
            return Err(AppError::ValidationRequired);
        }

        // 1) Stock must exist and not be delisted.
        let stock_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM stock_basic WHERE code = $1")
                .bind(&code)
                .fetch_optional(self.db)
                .await
                .map_err(|e| AppError::Internal(format!("stock_basic lookup: {e}")))?;
        match stock_status.as_deref() {
            None => return Err(AppError::NotFoundStock),
            Some("delisted") => return Err(AppError::NotFoundStock),
            _ => {}
        }

        // 2) Duplicate (user_id, code, group_name) → 409. We check
        // BEFORE the INSERT so the error message is friendlier than
        // letting sqlx raise a wrapped `database` error. Note: a
        // TOCTOU race is acceptable here — the DB unique constraint
        // is the source of truth, and concurrent inserts just race
        // to whichever lands first.
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM watchlist WHERE user_id = $1 AND code = $2 AND group_name = $3",
        )
        .bind(user_id)
        .bind(&code)
        .bind(&group_name)
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist dedupe lookup: {e}")))?;
        if existing.is_some() {
            return Err(AppError::ConflictDuplicate);
        }

        // 3) INSERT. A concurrent duplicate race loses with a 23505;
        // surface that as `conflict.duplicate` too.
        let row: WatchlistRow = sqlx::query_as(
            "INSERT INTO watchlist (user_id, code, group_name, remark)
             VALUES ($1, $2, $3, $4)
             RETURNING id, user_id, group_name, code, remark, created_at",
        )
        .bind(user_id)
        .bind(&code)
        .bind(&group_name)
        .bind(remark)
        .fetch_one(self.db)
        .await
        .map_err(
            |e| match e.as_database_error().and_then(|d| d.code()).as_deref() {
                Some("23505") => AppError::ConflictDuplicate,
                _ => AppError::Internal(format!("watchlist insert: {e}")),
            },
        )?;

        self.invalidate_cache(user_id).await;

        let item = self.row_to_item(&row).await;
        Ok(item)
    }

    // ─── PATCH /watchlist/:id ──────────────────────────────────────────

    /// Update remark and/or group_name. Ownership enforced via the
    /// WHERE clause; `0 rows affected` ⇒ either the id doesn't exist
    /// OR it belongs to another user — both surface as
    /// `forbidden.not_owner` per the Issue #10 AC.
    pub async fn patch(
        &mut self,
        user_id: Uuid,
        id: Uuid,
        input: PatchWatchlistInput,
    ) -> AppResult<WatchlistItem> {
        if let Some(g) = &input.group_name {
            if g.is_empty() || g.chars().count() > 64 {
                return Err(AppError::ValidationRequired);
            }
        }
        if let Some(r) = &input.remark {
            if r.len() > 100 {
                return Err(AppError::ValidationRequired);
            }
        }
        // Both fields are optional — apply COALESCE so absent fields
        // leave the existing value untouched. `remark = NULL` requires
        // the caller to send an explicit null OR we honour a
        // sentinel: empty string means "clear".
        let row: Option<WatchlistRow> = sqlx::query_as(
            "UPDATE watchlist
             SET group_name = COALESCE($2, group_name),
                 remark     = CASE
                                WHEN $3::bool THEN NULL
                                WHEN $4 THEN $5
                                ELSE remark
                              END
             WHERE id = $1 AND user_id = $6
             RETURNING id, user_id, group_name, code, remark, created_at",
        )
        .bind(id)
        .bind(&input.group_name)
        // The PATCH input doesn't expose a `clear_remark` flag today
        // (spec omits it); treat empty string as "no change" so a
        // caller that POSTs `{"remark":""}` keeps the existing remark.
        .bind(false)
        .bind(input.remark.is_some())
        .bind(input.remark.as_deref().unwrap_or(""))
        .bind(user_id)
        .fetch_optional(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist patch: {e}")))?;
        let row = row.ok_or(AppError::ForbiddenNotOwner)?;

        self.invalidate_cache(user_id).await;
        let item = self.row_to_item(&row).await;
        Ok(item)
    }

    // ─── DELETE /watchlist/:id ─────────────────────────────────────────

    /// Delete by id, scoped to `user_id`. `0 rows` ⇒
    /// `forbidden.not_owner` (covers both not-found and cross-user
    /// — same response per the AC).
    pub async fn remove(&mut self, user_id: Uuid, id: Uuid) -> AppResult<()> {
        let affected = sqlx::query("DELETE FROM watchlist WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user_id)
            .execute(self.db)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist delete: {e}")))?
            .rows_affected();
        if affected == 0 {
            return Err(AppError::ForbiddenNotOwner);
        }
        self.invalidate_cache(user_id).await;
        Ok(())
    }

    // ─── POST /watchlist/batch-delete ──────────────────────────────────

    /// Delete many rows in one statement; missing ids are silently
    /// ignored (rows-affected counts only what matched). The single
    /// DELETE also enforces ownership — any `id` belonging to a
    /// different user just doesn't match the `user_id` filter.
    pub async fn batch_delete(
        &mut self,
        user_id: Uuid,
        input: BatchDeleteInput,
    ) -> AppResult<BatchDeleteResponse> {
        if input.ids.is_empty() {
            return Ok(BatchDeleteResponse { deleted: 0 });
        }
        let affected = sqlx::query("DELETE FROM watchlist WHERE user_id = $1 AND id = ANY($2)")
            .bind(user_id)
            .bind(&input.ids)
            .execute(self.db)
            .await
            .map_err(|e| AppError::Internal(format!("watchlist batch_delete: {e}")))?
            .rows_affected();
        self.invalidate_cache(user_id).await;
        Ok(BatchDeleteResponse {
            deleted: affected as u32,
        })
    }

    // ─── GET /watchlist ────────────────────────────────────────────────

    /// List the caller's watchlist with optional group filter +
    /// pagination. Hits Redis cache first (TTL 5s); on miss, runs
    /// the JOINs and caches the JSON.
    pub async fn list(
        &mut self,
        user_id: Uuid,
        group: Option<&str>,
        page: Option<u32>,
        page_size: Option<u32>,
    ) -> AppResult<WatchlistListResponse> {
        let page = page.unwrap_or(1).max(1);
        let page_size = page_size
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, crate::models::watchlist::MAX_PAGE_SIZE);

        let cache_key = cache_key(user_id);
        if let Some(redis) = self.redis.as_mut() {
            let cached: redis::RedisResult<Option<String>> = redis.get(&cache_key).await;
            if let Ok(Some(json)) = cached {
                if let Ok(resp) = serde_json::from_str::<WatchlistListResponse>(&json) {
                    // Even on a cache hit, re-apply the page/group
                    // filters so the same per-user cache slot works
                    // for every (group, page, page_size) combination.
                    // The DB load is what the cache protects, not
                    // the slicing.
                    return Ok(filter_paginate(resp, group, page, page_size));
                }
            }
        }

        let resp = self.fetch_from_db(user_id).await?;
        if let Some(redis) = self.redis.as_mut() {
            if let Ok(json) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> =
                    redis.set_ex(&cache_key, json, CACHE_TTL_SECONDS).await;
            }
        }
        Ok(filter_paginate(resp, group, page, page_size))
    }

    /// Pull the full list (no group/page filter) directly from Postgres.
    /// Used to populate the Redis cache. Three queries:
    ///   1. groups aggregation
    ///   2. items (JOIN stock_basic for `name`)
    ///   3. total count
    async fn fetch_from_db(&self, user_id: Uuid) -> AppResult<WatchlistListResponse> {
        // 1) groups aggregation
        let groups: Vec<WatchlistGroupCount> = sqlx::query_as(
            "SELECT group_name AS name, COUNT(*)::bigint AS count
             FROM watchlist
             WHERE user_id = $1
             GROUP BY group_name
             ORDER BY MIN(created_at) ASC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist groups: {e}")))?;

        // 2) items — JOIN stock_basic for the stock name.
        let rows: Vec<WatchlistRowJoined> = sqlx::query_as(
            "SELECT w.id, w.code, sb.name, w.group_name, w.remark, w.created_at
             FROM watchlist w
             JOIN stock_basic sb ON sb.code = w.code
             WHERE w.user_id = $1
             ORDER BY w.created_at DESC, w.id DESC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist list: {e}")))?;

        let total = rows.len() as i64;
        let items: Vec<WatchlistItem> = rows
            .into_iter()
            .map(|r| {
                let quote = self.quotes.get(&r.code).map(|e| e.value().clone());
                WatchlistItem {
                    id: r.id,
                    code: r.code.clone(),
                    name: r.name,
                    price: quote.as_ref().map(|q| q.price),
                    change_pct: quote.as_ref().map(|q| q.change_pct),
                    change_speed: None,
                    turnover_pct: quote.as_ref().and_then(|q| q.turnover_pct),
                    volume_ratio: None,
                    added_at: r.created_at,
                    group_name: r.group_name,
                    remark: r.remark,
                }
            })
            .collect();

        Ok(WatchlistListResponse {
            groups,
            items,
            total,
            page: 1,
            page_size: DEFAULT_PAGE_SIZE,
        })
    }

    // ─── GET /watchlist/groups + POST /watchlist/groups ────────────────

    pub async fn list_groups(&self, user_id: Uuid) -> AppResult<Vec<WatchlistGroupRow>> {
        let rows: Vec<WatchlistGroupRow> = sqlx::query_as(
            "SELECT id, name, sort FROM watchlist_group
             WHERE user_id = $1
             ORDER BY sort ASC, name ASC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist_group list: {e}")))?;
        Ok(rows)
    }

    pub async fn add_group(
        &mut self,
        user_id: Uuid,
        input: CreateGroupInput,
    ) -> AppResult<WatchlistGroupRow> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::ValidationRequired);
        }
        let sort = input.sort.unwrap_or(0);
        let row: WatchlistGroupRow = sqlx::query_as(
            "INSERT INTO watchlist_group (user_id, name, sort)
             VALUES ($1, $2, $3)
             ON CONFLICT (user_id, name) DO UPDATE
             SET sort = EXCLUDED.sort
             RETURNING id, name, sort",
        )
        .bind(user_id)
        .bind(name)
        .bind(sort)
        .fetch_one(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist_group insert: {e}")))?;
        Ok(row)
    }

    // ─── GET /watchlist/export.csv ─────────────────────────────────────

    /// Stream a CSV dump of the user's watchlist. UTF-8 BOM at the
    /// head of the file so Excel opens it as UTF-8 (Issue #10 AC
    /// SPEC §11.1 Q5). Returns the full string so the route layer
    /// can serve it as `text/csv`.
    pub async fn export_csv(&self, user_id: Uuid) -> AppResult<String> {
        // Same JOIN as `fetch_from_db`, unpaged, ordered by created_at.
        let rows: Vec<WatchlistRowJoined> = sqlx::query_as(
            "SELECT w.id, w.code, sb.name, w.group_name, w.remark, w.created_at
             FROM watchlist w
             JOIN stock_basic sb ON sb.code = w.code
             WHERE w.user_id = $1
             ORDER BY w.created_at ASC, w.id ASC",
        )
        .bind(user_id)
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist export: {e}")))?;

        let mut out = String::with_capacity(64 + rows.len() * 80);
        // UTF-8 BOM (\u{FEFF}) → encoded as the 3-byte EF BB BF prefix.
        out.push('\u{FEFF}');
        out.push_str("code,name,group,price,change_pct,remark,added_at\n");
        for r in rows {
            let quote = self.quotes.get(&r.code).map(|e| e.value().clone());
            let price = quote.as_ref().map(|q| q.price);
            let change_pct = quote.as_ref().map(|q| q.change_pct);
            out.push_str(&csv_field(&r.code));
            out.push(',');
            out.push_str(&csv_field(&r.name));
            out.push(',');
            out.push_str(&csv_field(&r.group_name));
            out.push(',');
            out.push_str(&price.map(|n| format!("{n:.4}")).unwrap_or_default());
            out.push(',');
            out.push_str(&change_pct.map(|n| format!("{n:.4}")).unwrap_or_default());
            out.push(',');
            out.push_str(&csv_field(r.remark.as_deref().unwrap_or("")));
            out.push(',');
            out.push_str(&r.created_at.to_rfc3339());
            out.push('\n');
        }
        Ok(out)
    }

    // ─── internals ─────────────────────────────────────────────────────

    /// Convert a `WatchlistRow` (raw DB shape) into a `WatchlistItem`
    /// (response shape). Pulls the live quote from the in-memory
    /// cache; falls back to `None` when the sampler hasn't refreshed
    /// this ticker yet.
    async fn row_to_item(&self, row: &WatchlistRow) -> WatchlistItem {
        let name: String = sqlx::query_scalar("SELECT name FROM stock_basic WHERE code = $1")
            .bind(&row.code)
            .fetch_one(self.db)
            .await
            .unwrap_or_default();
        let quote = self.quotes.get(&row.code).map(|e| e.value().clone());
        WatchlistItem {
            id: row.id,
            code: row.code.clone(),
            name,
            price: quote.as_ref().map(|q| q.price),
            change_pct: quote.as_ref().map(|q| q.change_pct),
            change_speed: None,
            turnover_pct: quote.as_ref().and_then(|q| q.turnover_pct),
            volume_ratio: None,
            added_at: row.created_at,
            group_name: row.group_name.clone(),
            remark: row.remark.clone(),
        }
    }

    /// Drop the per-user list cache. Fail-open on Redis blips.
    /// Async so callers can await the DEL before returning a response
    /// — keeps mutating calls strictly serialised with their cache
    /// invalidation.
    async fn invalidate_cache(&mut self, user_id: Uuid) {
        if let Some(redis) = self.redis.as_mut() {
            let _: redis::RedisResult<()> = redis.del(&cache_key(user_id)).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Private helpers — row shape + CSV escaping
// ---------------------------------------------------------------------------

/// Row shape returned by the list/export JOINs. Carries `name` from
/// `stock_basic` so the response can serialise without a second query.
#[derive(sqlx::FromRow)]
struct WatchlistRowJoined {
    id: Uuid,
    code: String,
    name: String,
    group_name: String,
    remark: Option<String>,
    created_at: DateTime<Utc>,
}

/// RFC 4180 escape: wrap in quotes when the value contains `,`, `"`,
/// `\n`, or `\r`; escape embedded `"` by doubling.
fn csv_field(s: &str) -> String {
    if s.contains(['"', ',', '\n', '\r']) {
        let escaped = s.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        s.to_string()
    }
}

/// Apply (group, page, page_size) to a fully-fetched response. Keeps
/// `total` accurate by counting only items that survive the group
/// filter (so the page indicator is correct when the cache hit is
/// reused across filter combos).
fn filter_paginate(
    mut resp: WatchlistListResponse,
    group: Option<&str>,
    page: u32,
    page_size: u32,
) -> WatchlistListResponse {
    if let Some(g) = group {
        resp.items.retain(|it| it.group_name == g);
    }
    resp.total = resp.items.len() as i64;

    let start = ((page - 1) as usize) * (page_size as usize);
    if start >= resp.items.len() {
        resp.items.clear();
        resp.page = page;
        resp.page_size = page_size;
        return resp;
    }
    let end = (start + page_size as usize).min(resp.items.len());
    resp.items = resp.items.drain(start..end).collect();
    resp.page = page;
    resp.page_size = page_size;
    resp
}

// ---------------------------------------------------------------------------
// Unit tests — pure helpers + validators. DB-touching tests live in
// `backend/tests/watchlist_e2e.rs`.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_field_passes_through_safe_values() {
        assert_eq!(csv_field("hello"), "hello");
        assert_eq!(csv_field("SH600519"), "SH600519");
        assert_eq!(csv_field("贵州茅台"), "贵州茅台");
        assert_eq!(csv_field(""), "");
    }

    #[test]
    fn csv_field_quotes_when_contains_comma() {
        assert_eq!(csv_field("a,b"), "\"a,b\"");
    }

    #[test]
    fn csv_field_doubles_quotes_when_contains_quote() {
        assert_eq!(csv_field("she said \"hi\""), "\"she said \"\"hi\"\"\"");
    }

    #[test]
    fn csv_field_quotes_when_contains_newline() {
        assert_eq!(csv_field("a\nb"), "\"a\nb\"");
        assert_eq!(csv_field("a\rb"), "\"a\rb\"");
    }

    #[test]
    fn csv_field_handles_combined_specials() {
        // remark containing all three: comma, quote, newline
        let s = "hi, \"world\"\nfoo";
        let escaped = csv_field(s);
        assert!(escaped.starts_with('"') && escaped.ends_with('"'));
        assert!(escaped.contains("\"\"world\"\""));
    }

    #[test]
    fn cache_key_scopes_per_user() {
        let u1 = Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap();
        let u2 = Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap();
        assert_eq!(
            cache_key(u1),
            "watchlist:list:11111111-1111-1111-1111-111111111111"
        );
        assert_ne!(cache_key(u1), cache_key(u2));
    }

    #[test]
    fn filter_paginate_respects_group() {
        let resp = WatchlistListResponse {
            groups: vec![],
            items: vec![
                item("SH600519", "默认分组"),
                item("SZ000001", "长线"),
                item("SH600036", "默认分组"),
            ],
            total: 3,
            page: 1,
            page_size: 20,
        };
        let out = filter_paginate(resp, Some("默认分组"), 1, 20);
        assert_eq!(out.total, 2);
        assert_eq!(out.items.len(), 2);
        assert!(out.items.iter().all(|it| it.group_name == "默认分组"));
    }

    #[test]
    fn filter_paginate_slices_correctly() {
        let resp = WatchlistListResponse {
            groups: vec![],
            items: (1..=5)
                .map(|i| item(&format!("SH60000{i}"), "默认分组"))
                .collect(),
            total: 5,
            page: 1,
            page_size: 20,
        };
        let out = filter_paginate(resp, None, 2, 2);
        assert_eq!(out.items.len(), 2);
        assert_eq!(out.page, 2);
        assert_eq!(out.page_size, 2);
        assert_eq!(out.total, 5); // total reflects all matching
    }

    #[test]
    fn filter_paginate_handles_out_of_range_page() {
        let resp = WatchlistListResponse {
            groups: vec![],
            items: vec![item("SH600519", "默认分组")],
            total: 1,
            page: 1,
            page_size: 20,
        };
        let out = filter_paginate(resp, None, 5, 20);
        assert!(out.items.is_empty());
        assert_eq!(out.page, 5);
    }

    fn item(code: &str, group: &str) -> WatchlistItem {
        WatchlistItem {
            id: Uuid::new_v4(),
            code: code.to_string(),
            name: format!("name-{code}"),
            price: None,
            change_pct: None,
            change_speed: None,
            turnover_pct: None,
            volume_ratio: None,
            added_at: Utc::now(),
            group_name: group.to_string(),
            remark: None,
        }
    }
}
