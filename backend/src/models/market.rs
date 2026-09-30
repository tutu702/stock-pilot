//! Market data domain types.
//!
//! Shared by the TickFlow adapter (`adapters::tickflow`), the in-memory cache
//! (`jobs::market_sampler`), and the upcoming market routes (Issue #7).
//!
//! Mirrors SPEC §4.4 / §4.5 JSON shapes exactly — every public field name
//! matches the response key the SPEC documents so handler code stays a
//! thin pass-through.

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// China Standard Time (UTC+8). The market runs on CST so the trading-session
/// checks in `jobs::market_sampler` need a stable timezone handle.
pub static CST: FixedOffset = FixedOffset::east_opt(8 * 3600).expect("CST +08:00 offset is valid");

/// Session identifier returned by `GET /api/v1/market/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarketSession {
    Morning,
    Afternoon,
    Closed,
}

/// Per-stock quote snapshot — the unit the 3s sampler writes into the
/// in-memory cache and into Redis (`market:snapshot:{code}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub code: String,
    pub name: String,
    pub price: f64,
    pub change: f64,
    pub change_pct: f64,
    pub open: f64,
    pub prev_close: f64,
    pub high: f64,
    pub low: f64,
    pub volume: i64,
    pub amount: f64,
    pub turnover_pct: Option<f64>,
    pub pe_ttm: Option<f64>,
    pub pb: Option<f64>,
    pub timestamp: DateTime<FixedOffset>,
}

impl Quote {
    /// A-share colour rule (SPEC §11.3 A6): red ↑ / green ↓. Encoded here so
    /// handlers don't need to think about it; tests verify the boundary.
    pub fn direction(&self) -> QuoteDirection {
        if self.change > 0.0 {
            QuoteDirection::Up
        } else if self.change < 0.0 {
            QuoteDirection::Down
        } else {
            QuoteDirection::Flat
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteDirection {
    Up,
    Down,
    Flat,
}

/// One bar in a kline series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KlineBar {
    pub ts: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: i64,
    pub amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KlineResponse {
    pub period: String,
    pub code: String,
    pub bars: Vec<KlineBar>,
    /// Server-computed technicals (Issue #9). Always present in the
    /// payload, with `null`-padding for warm-up periods where the
    /// indicator is not yet defined.
    pub indicators: KlineIndicators,
}

/// Server-computed technicals shipped with each kline response. Inner
/// vectors are 1:1 with [`KlineResponse::bars`]; `null` entries correspond
/// to warm-up samples (e.g. the first 5 bars for MA5) so the frontend
/// can align index-by-index without skipping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct KlineIndicators {
    #[serde(default)]
    pub ma5: Vec<Option<f64>>,
    #[serde(default)]
    pub ma10: Vec<Option<f64>>,
    #[serde(default)]
    pub ma20: Vec<Option<f64>>,
    #[serde(default)]
    pub ma60: Vec<Option<f64>>,
    #[serde(default)]
    pub macd: MacdSet,
    #[serde(default)]
    pub kdj: KdjSet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MacdSet {
    /// EMA(fast) − EMA(slow). `None` until slow-period samples exist.
    pub diff: Vec<Option<f64>>,
    /// Signal-line EMA of `diff`. `None` until signal-period samples exist.
    pub dea: Vec<Option<f64>>,
    /// `2 * (diff - dea)` histogram. `None` until signal-period samples exist.
    pub hist: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct KdjSet {
    /// %K — fast stochastic.
    pub k: Vec<Option<f64>>,
    /// %D — slow stochastic (SMA of K over the last 3 periods).
    pub d: Vec<Option<f64>>,
    /// %J — `3K - 2D`. Sometimes used as a leading signal.
    pub j: Vec<Option<f64>>,
}

/// One minute-bar of intraday data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntradayPoint {
    pub ts: String,
    pub price: f64,
    pub volume: i64,
    pub avg_price: f64,
}

/// Index quote (上证 / 深证 / 创业板 / 科创综指).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexQuote {
    pub code: String,
    pub name: String,
    pub price: f64,
    pub change: f64,
    pub change_pct: f64,
    pub timestamp: DateTime<FixedOffset>,
}

/// Whole-market stats returned by `GET /api/v1/market/stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketStats {
    pub advance: u32,
    pub decline: u32,
    pub limit_up: u32,
    pub limit_down: u32,
    pub flat: u32,
    pub timestamp: DateTime<FixedOffset>,
}

/// One row in a rankings list (gainers / losers / volume).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankItem {
    pub rank: u32,
    pub code: String,
    pub name: String,
    pub price: f64,
    #[serde(default)]
    pub change_pct: f64,
    #[serde(default)]
    pub amount: f64,
    #[serde(default)]
    pub sparkline: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankResponse {
    #[serde(rename = "type")]
    pub rank_type: String,
    pub items: Vec<RankItem>,
    pub as_of: DateTime<FixedOffset>,
}

/// Result of `GET /api/v1/market/status`. `data_source` is always `"tickflow"`
/// for now — a future fallback adapter would surface its own name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketStatus {
    pub is_trading: bool,
    pub session: MarketSession,
    pub server_time: DateTime<FixedOffset>,
    pub last_data_update: DateTime<FixedOffset>,
    pub data_source: String,
    pub delay_seconds: u32,
}

/// Lightweight fundamentals block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fundamentals {
    pub main_business: String,
    pub industry: String,
    pub pe_ttm: f64,
    pub pb: f64,
    pub roe: f64,
    pub profit_growth_5y: Vec<f64>,
    pub dividend_yield: f64,
    pub as_of: String,
}

/// One hit from the ticker search endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub code: String,
    pub name: String,
    pub market: String,
    pub status: String,
}
