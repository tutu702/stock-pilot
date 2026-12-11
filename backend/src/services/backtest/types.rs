//! The report shapes — 方案 §8.5「指标以 Rust 侧为准」.
//!
//! ★ 这些类型**属于业务层**，不属于引擎：指标的口径是我们定死的
//!   （`metrics.rs` 从净值与成交单复算），引擎给的数只用来
//!   **交叉校验**（§8.5）。它们曾经住在 `adapters/akquant.rs` ——
//!   那让「引擎的实现细节」变成了业务类型的归属地，是 §8.1
//!   要纠正的那类问题。

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// Trade record — one row in the report's `trades` array.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TradeRow {
    pub ts: NaiveDate,
    pub code: String,
    pub side: TradeSide,
    pub price: f64,
    pub qty: u32,
    pub pnl: f64,
    pub commission: f64,
    /// Why the position was closed —— `Signal` / `StopLoss` /
    /// `TakeProfit` / `TrailingStop` / `MaxHold`（方案 §8.2 的取值域）。
    ///
    /// ★ **空串 = 引擎没给**：AKQuant 的 `trades` 不带 exit_reason
    ///   （实测恒为 null），所以出场原因由**订单的 tag** 承载。
    #[serde(default)]
    pub exit_reason: String,
}

/// The side of a trade.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TradeSide {
    Buy,
    Sell,
}

/// Equity curve sample — one per bar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EquityPoint {
    pub ts: NaiveDate,
    pub equity: f64,
    pub benchmark: f64,
}

/// Aggregated metrics. Strings to 4 dp per SPEC §11.3 / §4.8.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BacktestMetrics {
    pub total_return: f64,
    pub annualized: f64,
    pub max_drawdown: f64,
    pub sharpe: f64,
    pub win_rate: f64,
    pub trade_count: u32,
    pub avg_holding_days: f64,
    pub benchmark_total_return: f64,
    pub alpha: f64,
    /// The p50 of the Monte-Carlo maximum drawdown (自助法，种子写死).
    pub mc_dd_p50: f64,
    /// The p95 of the Monte-Carlo maximum drawdown.
    pub mc_dd_p95: f64,
}

/// The full report the service layer produces.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BacktestReport {
    pub metrics: BacktestMetrics,
    pub equity_curve: Vec<EquityPoint>,
    pub holdings_summary: HoldingsSummary,
    pub trades: Vec<TradeRow>,
    /// `year -> (month -> avg_return)`. The report layer serialises this
    /// as the SPEC §4.8 `heatmap` JSON shape.
    pub heatmap: BTreeMap<String, BTreeMap<String, f64>>,
    /// The factor attribution (方案 §3.8 / §11.3 的「因子归因」tab).
    ///
    /// ★ `None` = **没有算**（不是「算了但为空」）—— 归因需要面板里的
    ///   入场因子值，跑不到面板就没有归因。
    #[serde(default)]
    pub attribution: Option<FactorAttribution>,
}

/// The breakdown of the holdings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HoldingsSummary {
    /// Fraction of total equity-time each industry contributed.
    pub by_industry: HashMap<String, f64>,
    /// Histogram of holding-day buckets per SPEC §4.8.
    pub by_holding_days: HashMap<String, u32>,
    /// The per-instrument breakdown —— 「分标的」tab 的数据源.
    #[serde(default)]
    pub by_symbol: Vec<SymbolSummary>,
}

/// The per-instrument breakdown of the closed trades —— 「分标的」.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SymbolSummary {
    /// The instrument.
    pub code: String,
    /// The closed round trips.
    pub trades: u32,
    /// How many of them won.
    pub wins: u32,
    /// `wins / trades`（小数）.
    pub win_rate: f64,
    /// The summed net P&L.
    pub pnl: f64,
    /// The mean holding period in days.
    pub avg_holding_days: f64,
}

/// The factor attribution —— 盈利单与亏损单的入场信号日因子均值对比.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FactorAttribution {
    /// One row per factor.
    pub factors: Vec<FactorAttributionEntry>,
    /// The winning round trips.
    pub wins: u32,
    /// The losing round trips.
    pub losses: u32,
    /// What could NOT be attributed —— **说出来**（§8.7 的纪律：
    /// 算不出来的部分不许装成「没有」）。
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// One factor's attribution.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FactorAttributionEntry {
    /// The factor's name —— the panel column.
    pub factor: String,
    /// The mean value on the entry day of the winning trades.
    pub win_mean: Option<f64>,
    /// The mean value on the entry day of the losing trades.
    pub loss_mean: Option<f64>,
    /// `win_mean − loss_mean`.
    pub delta: Option<f64>,
    /// How many round trips carried a value for this factor.
    pub samples: u32,
}

/// Format a metric to 4 decimal places — the wire format of the report.
pub fn metric_4dp(v: f64) -> String {
    format!("{:.4}", v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_formatted_to_four_places() {
        assert_eq!(metric_4dp(0.123456789), "0.1235");
        assert_eq!(metric_4dp(-0.1), "-0.1000");
        assert_eq!(metric_4dp(0.0), "0.0000");
    }

    #[test]
    fn the_trade_side_round_trips_through_json() {
        let json = serde_json::to_string(&TradeSide::Buy).unwrap();
        assert_eq!(json, "\"buy\"");
        let back: TradeSide = serde_json::from_str("\"sell\"").unwrap();
        assert_eq!(back, TradeSide::Sell);
    }
}
