//! Backtest domain types — Issue #16 (SPEC §4.8, §5.5, §11.2).
//!
//! Two DB tables back the API:
//!   * `backtest_tasks`  — one row per submitted run, owns the lifecycle
//!   * `backtest_reports` — 1:1 with a successful task, holds the report JSON
//!
//! The wire shapes below mirror SPEC §4.8 exactly so the FE can render
//! the report without re-mapping.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

// ============================================================================
// Status enum — mirrors the `status` CHECK constraint on `backtest_tasks`.
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BacktestStatus {
    Queued,
    Running,
    Success,
    Failed,
    Cancelled,
}

impl BacktestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "success" => Ok(Self::Success),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(AppError::Internal(format!(
                "unknown backtest status `{other}`"
            ))),
        }
    }
}

// ============================================================================
// Cost struct — SPEC §4.8 input shape.
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestCost {
    pub commission: String, // 4-dp string per SPEC §11.3
    pub stamp_tax: String,
    pub slippage: String,
}

impl Default for BacktestCost {
    fn default() -> Self {
        Self {
            commission: "0.00025".into(),
            stamp_tax: "0.001".into(),
            slippage: "0.001".into(),
        }
    }
}

// ============================================================================
// POST /backtest input — matches SPEC §4.8 verbatim.
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct CreateBacktestRequest {
    pub strategy_id: Uuid,
    #[serde(default)]
    pub params: Value,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub initial_cash: String, // 4-dp string
    #[serde(default = "default_benchmark")]
    pub benchmark: String,
    #[serde(default)]
    pub cost: BacktestCost,
    /// `daily` | `weekly` | `monthly`.
    #[serde(default = "default_rebalance")]
    pub rebalance: String,
    /// `equal` | `signal`.
    #[serde(default = "default_weight_method")]
    pub weight_method: String,
    #[serde(default = "default_max_position_pct")]
    pub max_position_pct: String,
    #[serde(default = "default_stop_loss")]
    pub stop_loss_pct: String,
    #[serde(default = "default_take_profit")]
    pub take_profit_pct: String,
    #[serde(default = "default_max_holdings")]
    pub max_holdings: u32,
}

fn default_benchmark() -> String {
    "SH000300".into()
}
fn default_rebalance() -> String {
    "daily".into()
}
fn default_weight_method() -> String {
    "equal".into()
}
fn default_max_position_pct() -> String {
    "0.10".into()
}
fn default_stop_loss() -> String {
    "0.08".into()
}
fn default_take_profit() -> String {
    "0.30".into()
}
fn default_max_holdings() -> u32 {
    20
}

impl CreateBacktestRequest {
    /// SPEC §4.8 validation. Returns the first failure as
    /// `AppError::ValidationRequired` / `ValidationOutOfRange`. The
    /// service layer forwards the error unchanged so the FE gets the
    /// SPEC §4.2 envelope verbatim.
    pub fn validate(&self) -> AppResult<ValidatedBacktest> {
        // date range
        if self.start_date >= self.end_date {
            return Err(AppError::ValidationRequired);
        }
        let span_days = (self.end_date - self.start_date).num_days();
        if !(1..=365 * 5 + 1).contains(&span_days) {
            // SPEC §4.8: span ≤ 5y
            return Err(AppError::ValidationOutOfRange);
        }
        // cash ≥ 10000
        let initial_cash: f64 = self
            .initial_cash
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if initial_cash < 10_000.0 {
            return Err(AppError::ValidationOutOfRange);
        }
        // commission ∈ [0, 0.01]
        let commission: f64 = self
            .cost
            .commission
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..=0.01).contains(&commission) {
            return Err(AppError::ValidationOutOfRange);
        }
        // max_position_pct ∈ (0, 1]
        let max_position_pct: f64 = self
            .max_position_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..=1.0).contains(&max_position_pct) || max_position_pct == 0.0 {
            return Err(AppError::ValidationOutOfRange);
        }
        // max_holdings ∈ [1, 100]
        if !(1..=100).contains(&self.max_holdings) {
            return Err(AppError::ValidationOutOfRange);
        }
        // rebalance + weight_method
        match self.rebalance.as_str() {
            "daily" | "weekly" | "monthly" => {}
            _ => return Err(AppError::ValidationRequired),
        }
        match self.weight_method.as_str() {
            "equal" | "signal" => {}
            _ => return Err(AppError::ValidationRequired),
        }
        // stop_loss / take_profit ∈ [0, 1)
        let stop_loss: f64 = self
            .stop_loss_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..=1.0).contains(&stop_loss) {
            return Err(AppError::ValidationOutOfRange);
        }
        let take_profit: f64 = self
            .take_profit_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..=10.0).contains(&take_profit) {
            return Err(AppError::ValidationOutOfRange);
        }
        Ok(ValidatedBacktest {
            initial_cash,
            commission,
            max_position_pct,
            stop_loss,
            take_profit,
        })
    }
}

pub struct ValidatedBacktest {
    pub initial_cash: f64,
    pub commission: f64,
    pub max_position_pct: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
}

// ============================================================================
// DB row types — manual FromRow so we can decode the status + numeric
// fields without writing a full sqlx Type impl.
// ============================================================================

#[derive(Debug, Clone, FromRow)]
pub struct BacktestTaskRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub strategy_id: Uuid,
    pub params: Value,
    pub cost: Value,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// `numeric(20,4)` — Postgres returns this as a `String` unless we
    /// pull in `bigdecimal` / `rust_decimal`. We re-format the 4-dp
    /// representation when projecting to the DTO.
    pub initial_cash: String,
    pub benchmark: String,
    pub rebalance: String,
    pub weight_method: String,
    pub max_position_pct: Option<String>,
    pub stop_loss_pct: Option<String>,
    pub take_profit_pct: Option<String>,
    pub max_holdings: i32,
    pub status: String,
    pub progress: i32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

// ============================================================================
// Wire DTOs — what the FE sees.
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct BacktestTaskDto {
    pub id: Uuid,
    pub status: BacktestStatus,
    pub progress: u8,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub strategy_id: Uuid,
    pub params: Value,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub initial_cash: String,
    pub benchmark: String,
    pub rebalance: String,
    pub weight_method: String,
    pub max_position_pct: String,
    pub stop_loss_pct: String,
    pub take_profit_pct: String,
    pub max_holdings: u32,
    /// Error string for failed tasks (per SPEC §5.5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<BacktestTaskRow> for BacktestTaskDto {
    fn from(row: BacktestTaskRow) -> Self {
        let cost: BacktestCost = serde_json::from_value(row.cost).unwrap_or_default();
        let params = row.params;
        Self {
            id: row.id,
            status: BacktestStatus::from_str(&row.status).unwrap_or(BacktestStatus::Failed),
            progress: row.progress.clamp(0, 100) as u8,
            created_at: row.created_at,
            finished_at: row.finished_at,
            strategy_id: row.strategy_id,
            params,
            start_date: row.start_date,
            end_date: row.end_date,
            initial_cash: row.initial_cash,
            benchmark: row.benchmark,
            rebalance: row.rebalance,
            weight_method: row.weight_method,
            max_position_pct: row.max_position_pct.unwrap_or_else(|| "0.1000".into()),
            stop_loss_pct: row.stop_loss_pct.unwrap_or_else(|| "0.0800".into()),
            take_profit_pct: row.take_profit_pct.unwrap_or_else(|| "0.3000".into()),
            max_holdings: row.max_holdings.max(0) as u32,
            error: row.error,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BacktestListResponse {
    pub items: Vec<BacktestTaskDto>,
    pub page: u32,
    pub page_size: u32,
    pub total: u32,
}

/// One metrics entry — strings are 4-dp per SPEC §11.3.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestMetricsDto {
    pub total_return: String,
    pub annualized: String,
    pub max_drawdown: String,
    pub sharpe: String,
    pub win_rate: String,
    pub trade_count: u32,
    pub avg_holding_days: String,
    pub benchmark_total_return: String,
    pub alpha: String,
}

/// One equity-curve sample.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EquityPointDto {
    pub ts: NaiveDate,
    pub equity: String,
    pub benchmark: String,
}

/// One trade row in the report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeRowDto {
    pub ts: NaiveDate,
    pub code: String,
    pub side: String, // "buy" | "sell"
    pub price: String,
    pub qty: u32,
    pub pnl: String,
    pub commission: String,
}

/// Full report envelope (1:1 with the akquant adapter's BacktestReport).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestReportDto {
    pub metrics: BacktestMetricsDto,
    pub equity_curve: Vec<EquityPointDto>,
    pub holdings_summary: Value,
    pub trades: Vec<TradeRowDto>,
    pub heatmap: Value,
}

impl BacktestReportDto {
    /// Project the akquant `BacktestReport` into the wire DTO. Numbers
    /// are formatted as 4-dp strings per SPEC §11.3.
    pub fn from_akquant(r: &crate::adapters::akquant::BacktestReport) -> Self {
        let fmt = |v: f64| crate::adapters::akquant::metric_4dp(v);
        Self {
            metrics: BacktestMetricsDto {
                total_return: fmt(r.metrics.total_return),
                annualized: fmt(r.metrics.annualized),
                max_drawdown: fmt(r.metrics.max_drawdown),
                sharpe: fmt(r.metrics.sharpe),
                win_rate: fmt(r.metrics.win_rate),
                trade_count: r.metrics.trade_count,
                avg_holding_days: fmt(r.metrics.avg_holding_days),
                benchmark_total_return: fmt(r.metrics.benchmark_total_return),
                alpha: fmt(r.metrics.alpha),
            },
            equity_curve: r
                .equity_curve
                .iter()
                .map(|p| EquityPointDto {
                    ts: p.ts,
                    equity: fmt(p.equity),
                    benchmark: fmt(p.benchmark),
                })
                .collect(),
            holdings_summary: serde_json::json!({
                "by_industry": r.holdings_summary.by_industry,
                "by_holding_days": r.holdings_summary.by_holding_days,
            }),
            trades: r
                .trades
                .iter()
                .map(|t| TradeRowDto {
                    ts: t.ts,
                    code: t.code.clone(),
                    side: match t.side {
                        crate::adapters::akquant::TradeSide::Buy => "buy".into(),
                        crate::adapters::akquant::TradeSide::Sell => "sell".into(),
                    },
                    price: fmt(t.price),
                    qty: t.qty,
                    pnl: fmt(t.pnl),
                    commission: fmt(t.commission),
                })
                .collect(),
            heatmap: serde_json::to_value(&r.heatmap).unwrap_or(Value::Null),
        }
    }
}

/// `GET /backtest/:id` envelope: task + nullable report.
#[derive(Debug, Clone, Serialize)]
pub struct BacktestEnvelope {
    pub task: BacktestTaskDto,
    pub report: Option<BacktestReportDto>,
}

/// `POST /backtest` response — minimal while the worker is queued.
#[derive(Debug, Clone, Serialize)]
pub struct BacktestQueuedResponse {
    pub task_id: Uuid,
    pub status: BacktestStatus,
}
