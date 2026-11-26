//! 行情领域类型。
//!
//! TickFlow 适配器(`adapters::tickflow`)、内存行情缓存
//! (`jobs::market_sampler`)、行情路由共享这组类型。
//!
//! 字段名与 JSON 响应键一致,handler 保持薄壳不做额外映射。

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
    /// A 股配色:红涨绿跌。统一封装在这里,handler 不需要关心;
    /// 边界值由单元测试覆盖。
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
    /// 服务端计算的技术指标。响应中始终存在,warm-up 期间未定义的
    /// 指标以 `null` 占位。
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
    /// RSI(14).
    #[serde(default)]
    pub rsi: Vec<Option<f64>>,
    /// Bollinger bands (MA20 ± 2σ).
    #[serde(default)]
    pub boll: BollSet,
    /// Moving averages of the traded volume (the volume pane's rails).
    #[serde(default)]
    pub vol_ma5: Vec<Option<f64>>,
    #[serde(default)]
    pub vol_ma10: Vec<Option<f64>>,
    /// Turnover rate in percent — `None` when the free-float share count
    /// is unknown.
    #[serde(default)]
    pub turnover: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BollSet {
    /// MA20 + 2σ.
    pub upper: Vec<Option<f64>>,
    /// MA20.
    pub mid: Vec<Option<f64>>,
    /// MA20 − 2σ.
    pub lower: Vec<Option<f64>>,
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
    /// The traded value of the whole market (yuan).
    pub total_amount: f64,
    /// The average traded value per stock (yuan).
    pub avg_amount: f64,
    pub timestamp: DateTime<FixedOffset>,
}

/// A board (板块) and its constituents — the upstream publishes the 申万
/// industry classification as universes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    /// The upstream's universe id — `CN_Equity_SW1_220203`.
    pub id: String,
    /// The board name without the level prefix — `基础化工`.
    pub name: String,
    /// The classification level — `SW1` | `SW2` | `SW3`.
    pub level: String,
    /// The constituent symbols — `000001.SZ`.
    pub symbols: Vec<String>,
}

/// One board (板块) in the sector ranking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorItem {
    pub rank: u32,
    /// The board name — `基础化工`.
    pub name: String,
    /// How many stocks the board holds.
    pub count: u32,
    /// Equal-weighted average change of the constituents (percent).
    pub change_pct: f64,
    /// The strongest constituent of the board.
    pub leader: Option<SectorLeader>,
}

/// The stock leading a board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorLeader {
    pub code: String,
    pub name: String,
    pub change_pct: f64,
}

/// The sector ranking of `GET /market/sectors`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorResponse {
    /// Which boards were ranked — `all` | `industry` | `concept`.
    pub kind: String,
    pub items: Vec<SectorItem>,
    pub as_of: DateTime<FixedOffset>,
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
    /// The turnover rate in percent — `None` when the upstream omits it.
    #[serde(default)]
    pub turnover_pct: Option<f64>,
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
    /// The company name.
    pub name: String,
    /// The industry of the company (from `stock_basic`).
    pub industry: String,
    /// The listing date — `YYYY-MM-DD`.
    pub listing_date: Option<String>,
    /// The reporting period the numbers belong to — `YYYY-MM-DD`.
    pub period_end: Option<String>,
    /// When the report was published.
    pub announce_date: Option<String>,

    /// The last traded price — the valuation ratios are derived from it.
    pub price: Option<f64>,
    /// Price / earnings (static, based on the last annual EPS).
    pub pe: Option<f64>,
    /// Price / book value per share.
    pub pb: Option<f64>,
    /// Market capitalisation / revenue.
    pub ps: Option<f64>,
    /// Total market capitalisation (yuan).
    pub market_cap: Option<f64>,
    /// Free-float market capitalisation (yuan).
    pub float_cap: Option<f64>,

    /// Return on equity (percent).
    pub roe: Option<f64>,
    /// Return on assets (percent).
    pub roa: Option<f64>,
    /// Gross margin (percent).
    pub gross_margin: Option<f64>,
    /// Net margin (percent).
    pub net_margin: Option<f64>,

    /// Year-on-year revenue growth (percent).
    pub revenue_yoy: Option<f64>,
    /// Year-on-year net profit growth (percent).
    pub net_income_yoy: Option<f64>,

    /// Basic earnings per share.
    pub eps: Option<f64>,
    /// Book value per share.
    pub bps: Option<f64>,
    /// Operating cash flow per share.
    pub ocfps: Option<f64>,

    /// Debt-to-asset ratio (percent).
    pub debt_to_asset_ratio: Option<f64>,
    pub total_assets: Option<f64>,
    pub total_liabilities: Option<f64>,
    pub total_equity: Option<f64>,

    /// Revenue of the period (yuan).
    pub revenue: Option<f64>,
    /// Net profit of the period (yuan).
    pub net_income: Option<f64>,
    /// Net operating cash flow of the period (yuan).
    pub net_operating_cash_flow: Option<f64>,
    /// Capital expenditure of the period (yuan).
    pub capex: Option<f64>,

    /// Total shares (股).
    pub total_shares: Option<f64>,
    /// Free-float shares (股).
    pub float_shares: Option<f64>,
}

/// The raw financial statements of one instrument — the upstream payload
/// before the price is folded in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Financials {
    pub period_end: Option<String>,
    pub announce_date: Option<String>,
    pub eps: Option<f64>,
    pub bps: Option<f64>,
    pub ocfps: Option<f64>,
    pub roe: Option<f64>,
    pub roa: Option<f64>,
    pub gross_margin: Option<f64>,
    pub net_margin: Option<f64>,
    pub revenue_yoy: Option<f64>,
    pub net_income_yoy: Option<f64>,
    pub debt_to_asset_ratio: Option<f64>,
    pub revenue: Option<f64>,
    pub net_income: Option<f64>,
    pub total_assets: Option<f64>,
    pub total_liabilities: Option<f64>,
    pub total_equity: Option<f64>,
    pub net_operating_cash_flow: Option<f64>,
    pub capex: Option<f64>,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
    pub listing_date: Option<String>,
}

/// One daily bar of one instrument — the batch endpoint's row format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyBarRow {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Trading day — `YYYY-MM-DD`.
    pub trade_date: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// Volume in lots (100 shares).
    pub volume: i64,
    /// Amount in yuan.
    pub amount: f64,
}

/// The static facts of one instrument.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentInfo {
    /// Bare ticker — `600519`.
    pub code: String,
    pub name: String,
    /// `stock` / `etf` / `index` / …
    pub asset_type: String,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
    /// Listing date — `YYYY-MM-DD`.
    pub listing_date: Option<String>,
}
