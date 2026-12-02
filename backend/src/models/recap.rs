//! DTOs for the AI research features — market recap + stock analysis.
//!
//! Units follow the project-wide convention:
//!   * `change_pct` / `*_pct` are **percent numbers** (`2.36` = `+2.36%`),
//!     matching `crate::models::market::Quote::change_pct` and
//!     `crate::models::market::IndexQuote::change_pct`.
//!   * `turnover_pct` is a **percent number** (`5.74` = `5.74%`).
//!   * `amount` is in **yuan**.
//!
//! The recap prompt builder converts these to the "yi" unit the LLM
//! expects; the frontend renders them as-is.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Market overview
// ---------------------------------------------------------------------------

/// One core index in the market overview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverviewIndex {
    pub code: String,
    pub name: String,
    pub price: Option<f64>,
    /// Percent number (`1.23` = `+1.23%`).
    pub change_pct: Option<f64>,
}

/// Market breadth — how many stocks went up / down / flat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Breadth {
    pub total: u32,
    pub up: u32,
    pub down: u32,
    pub flat: u32,
    /// Share of advancing stocks, in percent.
    pub up_pct: f64,
    pub down_pct: f64,
    /// Mean / median change of the whole market, in percent.
    pub avg_pct: f64,
    pub median_pct: f64,
    /// Stocks up by >= 3% / down by <= -3%.
    pub strong_up: u32,
    pub strong_down: u32,
}

/// Limit-up / limit-down structure plus the consecutive-board ladder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LimitStats {
    pub limit_up: u32,
    /// Boards that touched the limit-up price but failed to close there.
    pub broken: u32,
    pub limit_down: u32,
    pub max_boards: u32,
    /// Seal rate in percent — `limit_up / (limit_up + broken)`.
    pub seal_rate: f64,
    /// The consecutive-board ladder, highest first.
    pub tiers: Vec<BoardTier>,
}

/// One rung of the consecutive-board ladder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardTier {
    /// Number of consecutive boards (1 = first board).
    pub boards: u32,
    pub count: u32,
}

/// How many stocks sit above their moving averages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrendStats {
    pub above_ma5: u32,
    pub above_ma20: u32,
    pub above_ma60: u32,
    pub above_ma5_pct: f64,
    pub above_ma20_pct: f64,
    pub above_ma60_pct: f64,
    pub new_high: u32,
    pub new_low: u32,
}

/// Turnover / volume-ratio aggregates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivityStats {
    pub avg_turnover: f64,
    /// Stocks whose turnover rate is >= 5%.
    pub high_turnover: u32,
    /// Share of stocks whose volume ratio is >= 1.5, in percent.
    pub high_vol_ratio: f64,
    /// Mean volume ratio of the market.
    pub vol_ratio: f64,
}

/// The whole-market aggregate the recap prompt is built from.
///
/// Assembled by `crate::services::market_overview::build_market_overview`
/// and shared with the dashboard so both surfaces use the same numbers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MarketOverview {
    /// The trading day the numbers belong to. `None` when no local data
    /// exists yet — callers must degrade instead of inventing figures.
    pub as_of: Option<NaiveDate>,
    /// The day the local `daily_metrics` wide table covers.
    ///
    /// It lags behind `as_of` when the daily sync has not caught up
    /// yet — the overview then describes the live market day and the UI
    /// says how far behind the local store is.
    pub local_date: Option<NaiveDate>,
    /// `"tickflow"` normally, `"degraded"` when the upstream was stale.
    pub data_source: String,
    pub indices: Vec<OverviewIndex>,
    pub breadth: Breadth,
    /// Traded value in yuan.
    pub total_amount: f64,
    pub limit: LimitStats,
    pub trend: TrendStats,
    pub activity: ActivityStats,
    pub emotion: EmotionScore,
    /// Industry boards, strongest first (top 5).
    pub industry_rank: Vec<SectorRankItem>,
    /// Industry boards, weakest first (bottom 5).
    pub industry_lagging: Vec<SectorRankItem>,
}

/// One ranked board (行业板块).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SectorRankItem {
    pub name: String,
    pub count: u32,
    /// Equal-weighted average change of the board, in percent.
    pub avg_pct: f64,
    pub up_count: u32,
    pub down_count: u32,
    pub leader: Option<SectorRankLeader>,
}

/// The strongest stock of a ranked board.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SectorRankLeader {
    pub code: String,
    pub name: String,
    /// Percent number.
    pub change_pct: f64,
}

// ---------------------------------------------------------------------------
// Emotion score
// ---------------------------------------------------------------------------

/// The six-dimension emotion score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EmotionScore {
    /// 0..=100.
    pub score: u8,
    /// 强势 / 偏暖 / 震荡 / 偏冷 / 冰点.
    pub label: String,
    /// One entry per dimension — the radar chart reads this.
    pub radar: Vec<EmotionRadarEntry>,
}

/// One dimension of the emotion radar.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EmotionRadarEntry {
    /// Stable key — `index` / `profit` / `money` / `speculation` / `resilience` / `mainline`.
    pub key: String,
    pub label: String,
    /// 0..=100.
    pub value: u8,
}

// ---------------------------------------------------------------------------
// Reports (persisted)
// ---------------------------------------------------------------------------

/// One archived AI market-recap report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct RecapReport {
    pub id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub as_of: NaiveDate,
    pub focus: String,
    /// The Markdown body.
    pub content: String,
    /// One-line summary shown in the history list.
    pub summary: String,
    pub emotion_score: Option<i32>,
    pub emotion_label: String,
    pub created_at: DateTime<Utc>,
}

/// One archived AI stock-analysis report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct StockAnalysisReport {
    pub id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub code: String,
    pub name: String,
    pub focus: String,
    pub content: String,
    pub summary: String,
    pub close: Option<f64>,
    /// The key price levels at generation time, kept for chart replay.
    #[serde(default)]
    pub levels: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}
