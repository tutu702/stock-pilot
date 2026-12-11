//! Watchlist domain types.
//!
//! Model layer supports:
//!   - Multi-group coexistence (`group_ids[]`)
//!   - Enriched row-level response (`EnrichedRow` / `EnrichedResponse`)
//!   - Import candidates (`ImportCandidate`)

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Type;
use std::collections::HashMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// AssetType — instrument type enum
// ---------------------------------------------------------------------------

/// Instrument type (stock / ETF / index). Stored in SQL as `varchar(16)`, all lowercase.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type, PartialEq, Eq, Default)]
#[sqlx(type_name = "VARCHAR", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum AssetType {
    #[default]
    Stock,
    Etf,
    Index,
}

impl AssetType {
    /// Infer board from symbol prefix (fallback logic).
    ///
    /// Rules (aligned with A-share codes):
    ///   - SH/SZ: 60/68/90 prefix → Stock (Shanghai main board / STAR / B-share)
    ///   - SH/SZ: 00/30/20 prefix → Stock (Shenzhen main board / ChiNext / B-share)
    ///   - SH/SZ: 51/56/58 prefix → Etf
    ///   - BJ: 43/83/87 prefix → Stock (Beijing Stock Exchange)
    ///   - Other → Stock (conservative default)
    pub fn from_symbol(symbol: &str) -> Self {
        let code = symbol.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if code.is_empty() {
            return AssetType::Stock;
        }
        // Prioritize 2-char prefix matching
        let prefix2 = &code[..code.len().min(2)];
        match prefix2 {
            "60" | "68" | "90" | "00" | "30" | "20" | "43" | "83" | "87" => AssetType::Stock,
            "51" | "56" | "58" => AssetType::Etf,
            _ => {
                // Fall back to 1-char prefix (safety net)
                match code.chars().next() {
                    Some('0') | Some('3') | Some('6') | Some('8') | Some('4') => AssetType::Stock,
                    Some('5') => AssetType::Etf,
                    _ => AssetType::Stock,
                }
            }
        }
    }

    /// Infer symbol from code (by market prefix)
    pub fn default_symbol(code: &str) -> String {
        let prefix2 = &code[..code.len().min(2)];
        match prefix2 {
            "60" | "68" | "90" | "51" | "56" | "58" => format!("SH{code}"),
            "00" | "30" | "20" => format!("SZ{code}"),
            "43" | "83" | "87" | "92" => format!("BJ{code}"),
            _ => code.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// WatchlistItem — watchlist table row
// ---------------------------------------------------------------------------

/// `watchlist` table row + JOIN `stock_basic.name` populated in response.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WatchlistItem {
    pub id: Uuid,
    pub user_id: Uuid,
    pub code: String,
    pub symbol: String,
    pub name: String,
    #[sqlx(rename = "asset_type")]
    pub asset_type: AssetType,
    pub group_ids: Vec<Uuid>,
    pub note: Option<String>,
    pub starred: bool,
    pub added_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// EnrichedRow — enriched row-level response
// ---------------------------------------------------------------------------

/// Enriched single row. The `ext` field is flattened to the top level on
/// serialization, e.g. `"ext__industry_rating__score": 78.5`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrichedRow {
    pub id: Uuid,
    pub code: String,
    pub symbol: String,
    pub name: String,
    pub asset_type: AssetType,
    pub group_ids: Vec<Uuid>,
    pub note: Option<String>,
    pub starred: bool,
    pub added_at: DateTime<Utc>,

    // Live quote fields (JOINed from QuoteCache, None when missing).
    // Units: `rt_pct` / `change_pct` are decimal fractions (0.0424 = +4.24%),
    // while `turnover_pct` is a percentage number (5.74 = 5.74%).
    pub rt_price: Option<f64>,
    pub rt_pct: Option<f64>,
    pub close: Option<f64>,
    pub change: Option<f64>,
    pub change_pct: Option<f64>,
    pub turnover_pct: Option<f64>,
    pub volume_ratio: Option<f64>,
    pub change_speed: Option<f64>,

    // Computed fields
    pub consecutive_limit_ups: i32,
    pub limit_up_price: Option<f64>,
    pub pct_since_added: Option<f64>,
    pub as_of: NaiveDate,

    // Daily-bar metrics (RSI14 / 60D momentum / volume ratio / signals).
    // `None` / empty when the symbol's price history is too short or the
    // upstream was unreachable — the table renders `—` in that case.
    #[serde(default)]
    pub rsi_14: Option<f64>,
    #[serde(default)]
    pub momentum_60d: Option<f64>,
    #[serde(default)]
    pub signals: Vec<String>,

    // Dynamic ext columns (flattened to top level)
    #[serde(flatten)]
    pub ext: serde_json::Map<String, serde_json::Value>,
}

/// Top-level response for `GET /api/v1/watchlist/enriched`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrichedResponse {
    pub rows: Vec<EnrichedRow>,
    pub groups: Vec<WatchlistGroup>,
    pub as_of: NaiveDate,
    pub elapsed_ms: u64,
    /// Per-tab member count and equal-weight average change, computed
    /// over the *unfiltered* row set so the group bar can show figures
    /// for every group regardless of which one is selected.
    ///
    /// Keys: `all`, `ungrouped`, and one entry per group id.
    #[serde(default)]
    pub tab_stats: HashMap<String, TabStat>,
    /// `"degraded"` when the prices are the last known ones — the upstream
    /// was unreachable and the rows carry a stale quote.
    #[serde(default)]
    pub data_source: String,
}

/// Member count + equal-weight average change of one group tab.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TabStat {
    /// Number of members.
    pub count: usize,
    /// Number of members that carried a usable change figure.
    pub sampled: usize,
    /// Equal-weight average change, as a fraction (0.012 = +1.2%).
    pub pct: Option<f64>,
}

// ---------------------------------------------------------------------------
// WatchlistGroup — group
// ---------------------------------------------------------------------------

/// Group (with `count` field). `list_with_counts` fills `count` via a single LEFT JOIN.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WatchlistGroup {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub color: Option<String>,
    pub sort: i32,
    /// Number of stocks in this group. Defaults to 0 on create; populated by
    /// aggregation query in `list_with_counts`.
    pub count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// WatchlistListResponse — list response (uniform return from write endpoints)
// ---------------------------------------------------------------------------

/// List response (with group counts). All write endpoints (add / batch /
/// remove / move / group_member add-remove / group CRUD) return this
/// structure so the frontend can immediately overwrite its local cache via
/// `setQueryData`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchlistListResponse {
    pub items: Vec<WatchlistItem>,
    pub groups: Vec<WatchlistGroup>,
    pub total: i64,
}

// ---------------------------------------------------------------------------
// Input DTOs
// ---------------------------------------------------------------------------

/// `POST /api/v1/watchlist` body.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateWatchlistInput {
    pub code: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub group_ids: Vec<Uuid>,
}

/// `POST /api/v1/watchlist/batch` body.
#[derive(Debug, Clone, Deserialize)]
pub struct BatchCreateWatchlistInput {
    pub codes: Vec<String>,
    #[serde(default)]
    pub group_ids: Vec<Uuid>,
}

/// `PATCH /api/v1/watchlist/{id}` body (partial update).
#[derive(Debug, Clone, Deserialize)]
pub struct PatchWatchlistInput {
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub starred: Option<bool>,
}

/// `POST /api/v1/watchlist/groups` body.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateGroupInput {
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

/// `PUT /api/v1/watchlist/groups/{id}` body.
#[derive(Debug, Clone, Deserialize)]
pub struct PatchGroupInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

/// `PUT /api/v1/watchlist/groups/reorder` body.
#[derive(Debug, Clone, Deserialize)]
pub struct ReorderGroupsInput {
    pub ordered_ids: Vec<Uuid>,
}

/// `POST /api/v1/watchlist/import-codes` body.
#[derive(Debug, Clone, Deserialize)]
pub struct ImportCodesInput {
    pub text: String,
}

// ---------------------------------------------------------------------------
// Import result
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ImportCandidate {
    pub code: String,
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub asset_type: Option<AssetType>,
    pub matched: bool,
    pub already_in_watchlist: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub provider: String,
    pub source: String,
    pub codes: Vec<String>,
    pub candidates: Vec<ImportCandidate>,
}

// ---------------------------------------------------------------------------
// OCR provider status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct OcrStatus {
    pub available: Vec<String>,
    pub recommended: String,
}

// ---------------------------------------------------------------------------
// Cache keys
// ---------------------------------------------------------------------------

pub fn list_cache_key(user_id: Uuid) -> String {
    format!("watchlist:list:{user_id}")
}

/// Enriched cache key. `ext_hash` should be a stable hash of the
/// ext_columns array (e.g. blake3 hex).
pub fn enriched_cache_key(user_id: Uuid, group: &str, ext_hash: &str) -> String {
    format!("watchlist:enriched:{user_id}:{group}:{ext_hash}")
}

pub fn groups_cache_key(user_id: Uuid) -> String {
    format!("watchlist:groups:{user_id}")
}

/// Per-group statistics cache key — the sidebar polls these for the
/// group sub-menu, so they are cached separately from the enriched rows.
pub fn group_stats_cache_key(user_id: Uuid) -> String {
    format!("watchlist:group_stats:{user_id}")
}

pub const LIST_CACHE_TTL: u64 = 5;
pub const ENRICHED_CACHE_TTL: u64 = 5;
pub const GROUPS_CACHE_TTL: u64 = 60;
pub const GROUP_STATS_CACHE_TTL: u64 = 10;

// ---------------------------------------------------------------------------
// SymbolMetrics — computed fields for enriched rows
//   (consecutive limit-ups / limit-up price / change speed)
// ---------------------------------------------------------------------------

/// Per-symbol computed metrics cached by the metrics job.
#[derive(Debug, Clone, Default)]
pub struct SymbolMetrics {
    /// Consecutive limit-up days.
    pub consecutive_limit_ups: i32,
    /// Limit-up price (computed by board rule: main board +10%,
    /// ChiNext/STAR +20%, ST +5%).
    pub limit_up_price: Option<f64>,
    /// 1-minute change speed (pct / min).
    pub change_speed: Option<f64>,
}

impl SymbolMetrics {
    /// Compute the limit-up price by board rules.
    ///
    /// ★ **本仓库曾有两套涨跌停实现**（`models/codes.rs::limit_pct` 与
    ///   `models/watchlist.rs::limit_ratio`），两套口径会给出不同的涨停价。
    ///   现在**唯一权威**是 `services::backtest::rules`（方案 §8.3.1）——
    ///   板块分档、ST 判定、新股窗口与半进位全在那一处。
    ///
    ///   ★ **ST 不许从名称推断**：只认 `instrument_profile.is_st`。
    ///   名字里带 ST 是过去的快照，改名与摘帽都会让它失真 —— 而失真
    ///   直接体现为「涨停价算错」。
    pub fn compute_limit_up_price(
        symbol: &str,
        is_st: bool,
        trade_date: chrono::NaiveDate,
        prev_close: Option<f64>,
    ) -> Option<f64> {
        crate::services::backtest::rules::limit_up_price_for(symbol, is_st, trade_date, prev_close)
    }

    /// Compute the limit-DOWN price — the mirror image of
    /// [`Self::compute_limit_up_price`].
    pub fn compute_limit_down_price(
        symbol: &str,
        is_st: bool,
        trade_date: chrono::NaiveDate,
        prev_close: Option<f64>,
    ) -> Option<f64> {
        crate::services::backtest::rules::limit_down_price_for(
            symbol, is_st, trade_date, prev_close,
        )
    }
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

/// Validate A-share code format: a 6-digit string. BJ codes are also 6 digits.
pub fn is_valid_code(code: &str) -> bool {
    !code.is_empty() && code.len() == 6 && code.chars().all(|c| c.is_ascii_digit())
}

/// Validate hex color format: `#RRGGBB` or `#RGB`.
pub fn is_valid_color(color: Option<&str>) -> bool {
    match color {
        None => true,
        Some(c) => {
            let c = c.trim_start_matches('#');
            (c.len() == 6 || c.len() == 3) && c.chars().all(|ch| ch.is_ascii_hexdigit())
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_type_default_is_stock() {
        assert_eq!(AssetType::default(), AssetType::Stock);
    }

    #[test]
    fn asset_type_from_symbol_classifies_correctly() {
        // SH main board / STAR / B-share
        assert_eq!(AssetType::from_symbol("SH600519"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("SH688981"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("SH900901"), AssetType::Stock);
        // SZ main board / ChiNext / B-share
        assert_eq!(AssetType::from_symbol("SZ000001"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("SZ300750"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("SZ200002"), AssetType::Stock);
        // ETF
        assert_eq!(AssetType::from_symbol("SH510170"), AssetType::Etf);
        assert_eq!(AssetType::from_symbol("SH560010"), AssetType::Etf);
        assert_eq!(AssetType::from_symbol("SH588000"), AssetType::Etf);
        // Beijing Stock Exchange
        assert_eq!(AssetType::from_symbol("BJ430001"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("BJ830001"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("BJ870001"), AssetType::Stock);
    }

    #[test]
    fn asset_type_from_symbol_handles_no_prefix() {
        // Bare code with no exchange prefix
        assert_eq!(AssetType::from_symbol("600519"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("510170"), AssetType::Etf);
    }

    #[test]
    fn asset_type_from_symbol_defaults_to_stock_on_unknown() {
        assert_eq!(AssetType::from_symbol(""), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("XX999999"), AssetType::Stock);
        assert_eq!(AssetType::from_symbol("ZZABCDEF"), AssetType::Stock);
    }

    #[test]
    fn asset_type_serde_lowercase() {
        let json = serde_json::to_string(&AssetType::Etf).unwrap();
        assert_eq!(json, "\"etf\"");
        let parsed: AssetType = serde_json::from_str("\"stock\"").unwrap();
        assert_eq!(parsed, AssetType::Stock);
    }

    #[test]
    fn default_symbol_adds_exchange_prefix() {
        assert_eq!(AssetType::default_symbol("600519"), "SH600519");
        assert_eq!(AssetType::default_symbol("000001"), "SZ000001");
        assert_eq!(AssetType::default_symbol("300750"), "SZ300750");
        assert_eq!(AssetType::default_symbol("510170"), "SH510170");
        assert_eq!(AssetType::default_symbol("830001"), "BJ830001");
        assert_eq!(AssetType::default_symbol("920190"), "BJ920190");
    }

    #[test]
    fn is_valid_code_accepts_6_digit() {
        assert!(is_valid_code("600519"));
        assert!(is_valid_code("000001"));
        assert!(is_valid_code("830001"));
    }

    #[test]
    fn is_valid_code_rejects_invalid() {
        assert!(!is_valid_code(""));
        assert!(!is_valid_code("60051")); // 5 digits
        assert!(!is_valid_code("6005191")); // 7 digits
        assert!(!is_valid_code("abc123")); // contains letters
        assert!(!is_valid_code("SH600519")); // contains prefix
    }

    #[test]
    fn is_valid_color_accepts_hex() {
        assert!(is_valid_color(None));
        assert!(is_valid_color(Some("#1e5eff")));
        assert!(is_valid_color(Some("#FFF")));
        assert!(is_valid_color(Some("#abc")));
        assert!(is_valid_color(Some("c8323a"))); // also allows without #
    }

    #[test]
    fn is_valid_color_rejects_invalid() {
        assert!(!is_valid_color(Some("")));
        assert!(!is_valid_color(Some("#")));
        assert!(!is_valid_color(Some("#12"))); // too short
        assert!(!is_valid_color(Some("#1234567"))); // too long
        assert!(!is_valid_color(Some("#zzzzzz"))); // not hex
    }

    #[test]
    fn cache_keys_are_per_user_and_scoped() {
        let u1 = Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap();
        let u2 = Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap();
        assert_ne!(list_cache_key(u1), list_cache_key(u2));
        assert_ne!(
            enriched_cache_key(u1, "all", "abc"),
            enriched_cache_key(u1, "ungrouped", "abc")
        );
        assert_ne!(
            enriched_cache_key(u1, "all", "abc"),
            enriched_cache_key(u1, "all", "def")
        );
    }

    // ─── SymbolMetrics limit-up price rules ─────────────────────────────
    //
    // ★ ST 由 `is_st` 标志决定 —— **不从名称推断**（方案 §8.3.1）。
    //   下面的 `st_comes_from_the_flag_not_from_the_name` 是这条的哨兵。

    /// 一个远离 ST 改价日与新股窗口的交易日。
    fn ordinary_day() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2024, 6, 3).unwrap()
    }

    #[test]
    fn limit_up_price_main_board_10pct() {
        let p =
            SymbolMetrics::compute_limit_up_price("SH600519", false, ordinary_day(), Some(1660.0));
        assert_eq!(p, Some(1826.0)); // 1660 * 1.10 = 1826
    }

    #[test]
    fn limit_up_price_chinext_20pct() {
        let p =
            SymbolMetrics::compute_limit_up_price("SZ300750", false, ordinary_day(), Some(200.0));
        assert_eq!(p, Some(240.0)); // 200 * 1.20 = 240
    }

    #[test]
    fn limit_up_price_star_20pct() {
        let p =
            SymbolMetrics::compute_limit_up_price("SH688981", false, ordinary_day(), Some(50.0));
        assert_eq!(p, Some(60.0)); // 50 * 1.20 = 60
    }

    #[test]
    fn limit_up_price_bj_30pct() {
        let p =
            SymbolMetrics::compute_limit_up_price("BJ830001", false, ordinary_day(), Some(10.0));
        assert_eq!(p, Some(13.0)); // 10 * 1.30 = 13
    }

    #[test]
    fn limit_up_price_st_5pct_before_the_unification() {
        // 2026-07-06 之前：主板 ST ±5%
        let day = chrono::NaiveDate::from_ymd_opt(2026, 7, 3).unwrap();
        let p = SymbolMetrics::compute_limit_up_price("SH600519", true, day, Some(100.0));
        assert_eq!(p, Some(105.0)); // 100 * 1.05 = 105
    }

    #[test]
    fn limit_up_price_st_is_10pct_after_the_unification() {
        // 2026-07-06 起：主板 ST 与主板同为 ±10%
        let day = chrono::NaiveDate::from_ymd_opt(2026, 7, 6).unwrap();
        let p = SymbolMetrics::compute_limit_up_price("SH600519", true, day, Some(100.0));
        assert_eq!(p, Some(110.0));
    }

    #[test]
    fn st_comes_from_the_flag_not_from_the_name() {
        // ★ 名称里的 "ST" 不再有任何分量 —— 只有一个布尔标志说了算。
        let day = chrono::NaiveDate::from_ymd_opt(2026, 7, 3).unwrap();
        let named_st = SymbolMetrics::compute_limit_up_price("SH600519", false, day, Some(100.0));
        assert_eq!(named_st, Some(110.0), "名称带 ST 不该改变涨停价");
        let flagged = SymbolMetrics::compute_limit_up_price("SH600519", true, day, Some(100.0));
        assert_eq!(flagged, Some(105.0), "标志位才决定 ST 的 ±5%");
    }

    #[test]
    fn limit_up_price_etf_returns_none() {
        let p = SymbolMetrics::compute_limit_up_price("SH510170", false, ordinary_day(), Some(1.0));
        assert_eq!(p, None);
    }

    #[test]
    fn limit_up_price_missing_prev_close_returns_none() {
        let p = SymbolMetrics::compute_limit_up_price("SH600519", false, ordinary_day(), None);
        assert_eq!(p, None);
    }

    #[test]
    fn limit_up_price_zero_prev_close_returns_none() {
        let p = SymbolMetrics::compute_limit_up_price("SH600519", false, ordinary_day(), Some(0.0));
        assert_eq!(p, None);
    }

    #[test]
    fn limit_up_price_rounds_to_cent() {
        let p =
            SymbolMetrics::compute_limit_up_price("SH600000", false, ordinary_day(), Some(100.0));
        assert_eq!(p, Some(110.0));
    }

    #[test]
    fn symbol_metrics_default_zero() {
        let m = SymbolMetrics::default();
        assert_eq!(m.consecutive_limit_ups, 0);
        assert_eq!(m.limit_up_price, None);
        assert_eq!(m.change_speed, None);
    }
}
