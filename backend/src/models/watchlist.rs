//! Watchlist domain types — Issue #10.
//!
//! Shapes mirror SPEC §4.6 exactly:
//!
//! ```text
//! GET /api/v1/watchlist
//! {
//!   "groups": [{"name": "默认分组", "count": 12}],
//!   "items":   [{"id", "name", "price", "change_pct", "added_at", "group_name", "remark"}],
//!   "total": 17, "page": 1, "page_size": 20
//! }
//! ```
//!
//! The watchlist tables (see `init_db.sql` 002 block) store `group_name`
//! as a denormalised `varchar(64)` rather than FK-referencing
//! `watchlist_group.id`. Two reasons:
//!   1. The SPEC §4.6 GET response keys on `name`, not `id`.
//!   2. A user can have items in a group that's been deleted from
//!     `watchlist_group` (the group is purely a sidebar hint).
//!
//! Inputs the route layer parses from JSON bodies; outputs the route
//! layer serialises back to clients. The service layer threads the
//! raw DB row type `WatchlistRow` between them.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One row of the inner `items[]` array in the GET response (SPEC §4.6).
/// Live fields (`price`, `change_pct`, `change_speed`, `turnover_pct`,
/// `volume_ratio`) are joined in from the in-memory `QuoteCache` so
/// the page renders without an N+1 round-trip per row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchlistItem {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    /// From the QuoteCache. `null` when the sampler hasn't refreshed
    /// the ticker yet — frontend falls back to a dash.
    pub price: Option<f64>,
    pub change_pct: Option<f64>,
    /// Not yet populated from upstream — Issue #10 ships these as
    /// `null` to honour the SPEC §4.6 contract; a follow-up that
    /// surfaces intraday velocity data can fill them in.
    pub change_speed: Option<f64>,
    pub turnover_pct: Option<f64>,
    pub volume_ratio: Option<f64>,
    pub added_at: DateTime<Utc>,
    pub group_name: String,
    pub remark: Option<String>,
}

/// One entry in the inner `groups[]` array — the per-group item count
/// derived from the `watchlist` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WatchlistGroupCount {
    pub name: String,
    pub count: i64,
}

/// Top-level response shape for `GET /api/v1/watchlist`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchlistListResponse {
    pub groups: Vec<WatchlistGroupCount>,
    pub items: Vec<WatchlistItem>,
    pub total: i64,
    pub page: u32,
    pub page_size: u32,
}

/// A row from `watchlist_group` — used by `GET /watchlist/groups` and
/// `POST /watchlist/groups` (raw CRUD on the sidebar groupings).
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WatchlistGroupRow {
    pub id: Uuid,
    pub name: String,
    pub sort: i32,
}

/// POST /watchlist body.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateWatchlistInput {
    pub code: String,
    /// Defaults to `'默认分组'` (matches the DB column default).
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(default)]
    pub remark: Option<String>,
}

/// PATCH /watchlist/:id body.
#[derive(Debug, Clone, Deserialize)]
pub struct PatchWatchlistInput {
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub group_name: Option<String>,
}

/// POST /watchlist/batch-delete body.
#[derive(Debug, Clone, Deserialize)]
pub struct BatchDeleteInput {
    pub ids: Vec<Uuid>,
}

/// POST /watchlist/batch-delete response.
#[derive(Debug, Clone, Serialize)]
pub struct BatchDeleteResponse {
    pub deleted: u32,
}

/// POST /watchlist/groups body.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateGroupInput {
    pub name: String,
    #[serde(default)]
    pub sort: Option<i32>,
}

/// Raw row read from the `watchlist` table (SQL → service → model).
/// `FromRow` derives so sqlx can populate the struct directly.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WatchlistRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub group_name: String,
    pub code: String,
    pub remark: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Default group name when a POST omits `group_name`. Mirrors the
/// `DEFAULT '默认分组'` column default in `init_db.sql`.
pub const DEFAULT_GROUP_NAME: &str = "默认分组";

/// Default page size for `GET /watchlist` when the caller omits
/// `page_size`.
pub const DEFAULT_PAGE_SIZE: u32 = 20;

/// Max page size — the spec doesn't bound this, so we cap it at 100
/// to prevent a malicious client from forcing a full-table scan + large
/// JSON payload.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Redis cache key for the per-user list response (TTL 5s).
pub fn cache_key(user_id: Uuid) -> String {
    format!("watchlist:list:{user_id}")
}

/// Redis cache TTL (seconds). Per the Issue #10 AC.
pub const CACHE_TTL_SECONDS: u64 = 5;
