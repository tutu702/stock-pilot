//! The backtest **engine contract** — 方案 §8.1.
//!
//! ★ **契约归属**：trait 的所有者是**业务层**，不是 `adapters/`。
//!   理由：`adapters/` 只放外部依赖的实现；契约本身是业务语义
//!   （「引擎吃什么、吐什么」），换引擎不该动调用方。
//!   本文件是本仓库**唯一**的引擎契约位置 ——
//!   `adapters/akquant.rs` 的 `AkquantEngine` 是它当前的**唯一实现**
//!   （§8.1：内置 Rust 撮合内核已取消）。
//!
//! ★ **引擎不重算因子**（§7.2 第五条）：喂给引擎的 `bars` 是**原始价**
//!   的日线 + 涨跌停价列；`signals` 是 **Rust 侧**算好的每日候选集合。
//!   引擎只负责「候选集合 → 订单 → 成交」。
//!
//! ★ **失败不许降级**（§7.2 第三条）：引擎不可用 / 超时 / 抛异常一律
//!   返回 `AppError::UpstreamStrategyRuntime`（HTTP 502），
//!   **绝不**降级成「空结果」—— 那等于告诉用户「没信号」，是假的。

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AppResult;

// ============================================================================
// The contract.
// ============================================================================

/// The backtest engine — the seam between「我们决定买什么」and「谁撮合」.
///
/// ★ `signals` 是**逐日**的候选集合：每个交易日一个条目，条目里是
///   当日入选标的的分数（Rust 侧 `score_panel` 算的，唯一打分内核）。
///   引擎**不判断**该不该买 —— 那是策略求值的事。
#[async_trait]
pub trait BacktestEngine: Send + Sync {
    /// Run the engine over the panel + the daily candidate sets.
    async fn run(
        &self,
        bars: &[EngineBar],
        signals: &[EngineSignal],
        spec: &EngineSpec,
    ) -> AppResult<EngineOutcome>;
}

// ============================================================================
// The panel shapes — engine-neutral on purpose.
// ============================================================================

/// One bar of the panel the engine receives.
///
/// ★ The **limit prices are columns, not flags** (§8.3.2): AKQuant reads
///   `limit_up` / `limit_down` as *prices* from the bar's extra columns,
///   while this repo's daily table has *boolean* columns of those names and
///   the prices live in `limit_up_price` / `limit_down_price`. The rename
///   happens in exactly one place — the sidecar (`akquant_engine.py`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineBar {
    /// The trade date (ISO).
    pub date: String,
    /// The instrument.
    pub symbol: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    /// The limit-up **price**.
    pub limit_up_price: Option<f64>,
    /// The limit-down **price**.
    pub limit_down_price: Option<f64>,
}

/// The candidate set for one date — the scores Rust computed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineSignal {
    /// The trade date (ISO) — the axis the cross-section runs on.
    pub date: String,
    /// The score of every candidate that date.
    pub scores: BTreeMap<String, f64>,
    /// The names the strategy wants to **exit** that day.
    ///
    /// ★ 出场是**独立**于候选集合的一条通道：`liquidate_unmentioned=False`
    ///   意味着「没入选的持仓不动」，所以「要卖出」不能靠「不进候选」
    ///   来表达 —— 那样卖单根本不会发出去。胶水策略按这张表**显式下单**。
    #[serde(default)]
    pub exits: Vec<String>,
}

/// The engine's configuration — **every knob is explicit**.
///
/// ★ §8.3.2「引擎参数一律显式传」：AKQuant 的默认值**不是契约**
///   (`enforce_price_limit` 默认 `False`、`time_in_force` 两条构造路径
///   默认值不同、`slippage` 必须是 dict)。任何依赖默认值的口径都要
///   在这里显式写死，并进 `lock_hash`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineSpec {
    /// The starting cash.
    pub initial_cash: f64,
    /// The broker commission rate.
    pub commission_rate: f64,
    /// The stamp tax rate (sell side only).
    pub stamp_tax_rate: f64,
    /// The transfer fee rate.
    pub transfer_fee_rate: f64,
    /// The minimum commission per order.
    pub min_commission: f64,
    /// The slippage — a dict (`{"type": "percent", "value": 0.0005}` or
    /// `{"type": "zero"}`). ★ **必须显式传**（§8.3.2）：裸数字会让
    /// AKQuant 抛 `TypeError`。
    pub slippage: serde_json::Value,
    /// How many names to hold.
    pub top_n: usize,
    /// `equal` or `score` weighting.
    pub weight_mode: String,
    /// Whether the engine enforces the price limit.
    pub enforce_price_limit: bool,
    /// `strict` or `one_word`.
    pub price_limit_mode: String,
    /// Whether T+1 applies.
    pub t_plus_one: bool,
    /// The board lot.
    pub lot_size: i64,
    /// Whether the last bar liquidates the positions.
    pub exit_on_last_bar: bool,
    /// Whether names that are not in the candidate set are sold.
    ///
    /// ★ **默认 `false`**（§8.11.3 #7 / P7 探针）：`true` 会把「没入选
    ///   的持仓」**每天**清仓 —— 「持有到出场信号」的策略会退化成
    ///   「每日换仓」，净值完全不同而且**不报错**。这是最容易静默
    ///   毁掉净值的一条开关。
    pub liquidate_unmentioned: bool,
    /// The trading days per year (for the annualisation).
    pub days_per_year: u32,
    /// The risk-free rate.
    pub risk_free_rate: f64,
    /// The trading timezone.
    pub timezone: String,
    /// The static stop loss — a fraction of the entry price. 0 = off.
    ///
    /// ★ **比例是我们的口径，价差是引擎的口径**（§8.3.1）：换算写在
    ///   `rules.rs::stop_loss_trigger` 一处，胶水拿到的已经是价格。
    pub stop_loss_pct: f64,
    /// The static take profit — a fraction of the entry price. 0 = off.
    pub take_profit_pct: f64,
    /// The trailing stop — a fraction of the reference price. 0 = off.
    ///
    /// ★ AKQuant 的 `trail_offset` 是**绝对价差**（§8.3.1），所以这
    ///   个比例要按参考位换算 —— 而且**参考位抬高后必须重算**。
    pub trailing_stop_pct: f64,
    /// The maximum holding period, in trading days. 0 = off.
    pub max_hold_days: i64,
}

impl Default for EngineSpec {
    fn default() -> Self {
        Self {
            initial_cash: 1_000_000.0,
            commission_rate: 0.00025,
            stamp_tax_rate: 0.0,
            transfer_fee_rate: 0.0,
            min_commission: 5.0,
            slippage: serde_json::json!({ "type": "zero" }),
            top_n: 10,
            weight_mode: "equal".to_string(),
            enforce_price_limit: true,
            price_limit_mode: "strict".to_string(),
            t_plus_one: true,
            lot_size: 100,
            exit_on_last_bar: true,
            liquidate_unmentioned: false,
            days_per_year: 252,
            risk_free_rate: 0.0,
            timezone: "Asia/Shanghai".to_string(),
            stop_loss_pct: 0.0,
            take_profit_pct: 0.0,
            trailing_stop_pct: 0.0,
            max_hold_days: 0,
        }
    }
}

// ============================================================================
// The engine's answer.
// ============================================================================

/// One order the engine reported.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineOrder {
    pub symbol: Option<String>,
    pub side: String,
    pub quantity: Option<f64>,
    pub filled_quantity: Option<f64>,
    pub price: Option<f64>,
    pub commission: Option<f64>,
    pub status: String,
    pub reject_reason: String,
    /// The order's tag —— the glue's **exit reason**（`signal` /
    /// `stop_loss` / `take_profit` / `trailing_stop` / `max_hold`）。
    ///
    /// ★ AKQuant 的 `trades` **不带 exit_reason**（实测为 null），所以
    ///   出场原因只能由订单的 tag 承载 —— 否则报告里的 exit_reason
    ///   全是空的，用户分不清「止损出场」与「信号出场」。
    #[serde(default)]
    pub tag: String,
    /// When the order was created — nanoseconds since the epoch.
    #[serde(default)]
    pub created_at: Option<i64>,
    /// When the order was last updated — nanoseconds since the epoch.
    #[serde(default)]
    pub updated_at: Option<i64>,
}

/// One closed round trip the engine reported.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineTrade {
    pub symbol: Option<String>,
    pub entry_price: Option<f64>,
    pub exit_price: Option<f64>,
    pub quantity: Option<f64>,
    pub pnl: Option<f64>,
    pub net_pnl: Option<f64>,
    pub commission: Option<f64>,
    pub exit_reason: Option<String>,
    pub duration_bars: Option<f64>,
}

/// One point of the daily equity curve.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineEquityPoint {
    /// The Unix timestamp of the bar (seconds).
    pub ts: Option<f64>,
    /// The portfolio value.
    pub equity: Option<f64>,
}

/// The engine's answer.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineOutcome {
    /// Whether the run succeeded.
    #[serde(default)]
    pub ok: bool,
    /// The closed trades.
    #[serde(default)]
    pub trades: Vec<EngineTrade>,
    /// The orders (including the rejected ones).
    #[serde(default)]
    pub orders: Vec<EngineOrder>,
    /// The daily equity curve.
    #[serde(default)]
    pub equity_curve: Vec<EngineEquityPoint>,
    /// AKQuant's own metrics — **cross-check only**（§8.5）。
    #[serde(default)]
    pub akquant_metrics: BTreeMap<String, Option<f64>>,
    /// The engine version — part of the evidence chain（§8.7）。
    #[serde(default)]
    pub engine_version: String,
}
