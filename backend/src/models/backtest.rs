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
// The strategy reference — 方案 §8.9 的「修复 ③」.
// ============================================================================

/// How a run refers to its strategy.
///
/// ★ 文件策略与 DB 策略**都能**回测：文件注册表里的 builtin 策略在
///   `strategy` 表里没有行，光靠 `strategy_id` 建不了任务。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StrategyRefKind {
    /// A file strategy — the id is the `.py` file's `META.id`.
    File,
    /// A DB strategy — the id is the `strategy` table's uuid.
    Db,
}

/// The strategy a run refers to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyRef {
    pub kind: StrategyRefKind,
    pub id: String,
}

impl StrategyRef {
    /// A file strategy reference.
    pub fn file(id: impl Into<String>) -> Self {
        Self {
            kind: StrategyRefKind::File,
            id: id.into(),
        }
    }

    /// A DB strategy reference.
    pub fn db(id: Uuid) -> Self {
        Self {
            kind: StrategyRefKind::Db,
            id: id.to_string(),
        }
    }
}

// ============================================================================
// POST /backtest input — matches SPEC §4.8 verbatim.
// ============================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CreateBacktestRequest {
    /// The DB strategy id — **optional** since 方案 §8.9 的「修复 ③」:
    /// the file registry's builtin strategies have **no row** in the
    /// `strategy` table, so `backtest_tasks.strategy_id` had to become
    /// nullable (the FK stays — a NULL does not trigger it).
    #[serde(default)]
    pub strategy_id: Option<Uuid>,
    /// The strategy reference — `{kind: "file"| "db", id}`.
    ///
    /// * `file` — the id is the `.py` file's `META.id` (e.g. `breakout_ma20`);
    /// * `db`   — the id is the `strategy` table's uuid.
    ///
    /// ★ When both are given the **file** wins — the `.py` is the source
    ///   of truth (§7.0), the DB row is only a cache of its META.
    #[serde(default)]
    pub strategy_ref: Option<StrategyRef>,
    #[serde(default)]
    pub params: Value,
    /// The codes the run tests — the universe.
    ///
    /// ★ 空 = **用户的自选股**（有界、可解释）；自选股也空才退回全市场，
    ///   而全市场会被内存闸拦住（§8.6 的「内存闸」）。
    ///   **不写死 5 只票** —— 那是旧 worker 的脚手架（§8.9 的「修复 ②」）。
    #[serde(default)]
    pub universe: Vec<String>,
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
    /// The trailing stop — a fraction of the running high. "0" = off.
    ///
    /// ★ 移动止损**走引擎的 trail 单**（§8.3.1）：引擎要的是**绝对
    ///   价差**，比例由胶水按参考位换算 —— 而且参考位抬高后要重算。
    #[serde(default = "default_trailing_stop")]
    pub trailing_stop_pct: String,
    /// The maximum holding period, in trading days. 0 = off.
    ///
    /// ★ 0 = 用策略自己声明的 `MAX_HOLD_DAYS`；>0 = 覆盖它。
    #[serde(default)]
    pub max_hold_days: i32,
    #[serde(default = "default_max_holdings")]
    pub max_holdings: u32,
    /// The price basis of the **signal** side —— qfq（默认）/ hfq / raw。
    ///
    /// ★ **信号用复权连续价、成交用原始价**（方案 §8.3.2）：这个字段
    ///   只管**面板**（因子与信号）那一侧；送进撮合的永远是原始价。
    /// ★ 默认 **qfq**（前复权）：除权日的价格跳空是**假的**，不复权的
    ///   信号会把那一下当成真的崩盘。撮合那一侧不受影响。
    #[serde(default = "default_price_basis")]
    pub price_basis: String,
    /// The qfq anchor —— 缺省 = 区间末日（方案 §8.2）。
    ///
    /// ★ 换锚点就是换价：同一批 bars 在不同锚点下的前复权价不同，
    ///   所以锚点必须进 lock_hash（§8.2 / §14 的「qfq 依赖锚点」）。
    #[serde(default)]
    pub price_anchor_date: Option<NaiveDate>,
    /// ★ **绕开单飞**（方案 §8.6 第 2 条）：true = 这一次**自己跑**，
    ///   不搭车、不复用 —— 即使同键的计算正在进行或刚完成。
    ///
    ///   键里掺了它 ⇒ force 的请求永远不会撞上别人的结果。
    #[serde(default)]
    pub force: bool,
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
fn default_trailing_stop() -> String {
    "0".into()
}
fn default_max_holdings() -> u32 {
    20
}
fn default_price_basis() -> String {
    "qfq".into()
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
        // stop_loss ∈ [0, 1) —— 1.0 会让触发价落到 0，那不是止损。
        let stop_loss: f64 = self
            .stop_loss_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..1.0).contains(&stop_loss) && stop_loss != 0.0 {
            return Err(AppError::ValidationOutOfRange);
        }
        let take_profit: f64 = self
            .take_profit_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..=10.0).contains(&take_profit) {
            return Err(AppError::ValidationOutOfRange);
        }
        // trailing_stop ∈ [0, 1) —— 1.0 意味着「回撤 100% 才止损」，
        // 那不是止损。
        let trailing_stop: f64 = self
            .trailing_stop_pct
            .parse()
            .map_err(|_| AppError::ValidationRequired)?;
        if !(0.0..1.0).contains(&trailing_stop) && trailing_stop != 0.0 {
            return Err(AppError::ValidationOutOfRange);
        }
        // max_hold_days ∈ [0, 500] —— 0 = 不限。
        if !(0..=500).contains(&self.max_hold_days) {
            return Err(AppError::ValidationOutOfRange);
        }
        // price_basis —— 三档写死（§8.3.2）。拼错一个字母**静默**变成
        // 别的口径，比报错坏得多 —— 所以这里单独一个错误码。
        if crate::models::market::PriceBasis::parse(&self.price_basis).is_none() {
            return Err(AppError::ValidationPriceBasis(format!(
                "{} 不是合法价格口径（可选：qfq / hfq / raw）",
                self.price_basis
            )));
        }
        Ok(ValidatedBacktest {
            initial_cash,
            commission,
            max_position_pct,
            stop_loss,
            take_profit,
            trailing_stop,
            max_hold_days: self.max_hold_days,
        })
    }
}

pub struct ValidatedBacktest {
    pub initial_cash: f64,
    pub commission: f64,
    pub max_position_pct: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub trailing_stop: f64,
    pub max_hold_days: i32,
}

// ============================================================================
// DB row types — manual FromRow so we can decode the status + numeric
// fields without writing a full sqlx Type impl.
// ============================================================================

#[derive(Debug, Clone, FromRow)]
pub struct BacktestTaskRow {
    pub id: Uuid,
    pub user_id: Uuid,
    /// The DB strategy — `None` for a file strategy (§8.9 的「修复 ③」).
    pub strategy_id: Option<Uuid>,
    /// The strategy reference — `{kind: "file"| "db", id}`.
    ///
    /// Raw JSON in the row (the column is `jsonb`); the typed
    /// [`StrategyRef`] is the wire shape.
    pub strategy_ref: Option<Value>,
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
    /// The kind of the task —— backtest / optimize / walk_forward（§8.10）。
    pub kind: String,
    pub status: String,
    pub progress: i32,
    pub error: Option<String>,
    /// The run fingerprint —— 「这个结果是怎么来的」（方案 §8.2）。
    ///
    /// ★ **同 lock_hash ⇒ 同一次运行**：它覆盖策略代码、参数、数据
    ///   代次、区间与引擎配置。前端据此显示「可复现」徽章。
    pub lock_hash: Option<String>,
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
    /// The DB strategy — `None` for a file strategy.
    pub strategy_id: Option<Uuid>,
    /// The strategy reference — `{kind: "file"| "db", id}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy_ref: Option<Value>,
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
    /// The kind of the task —— backtest / optimize / walk_forward（§8.10）。
    ///
    /// ★ 前端据此分流：优化任务的「结果」不是回测报告，而是网格结果。
    pub kind: BacktestTaskKind,
    /// Error string for failed tasks (per SPEC §5.5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The run fingerprint —— 「这个结果是怎么来的」（方案 §8.2）。
    ///
    /// ★ **同 lock_hash ⇒ 同一次运行**：它覆盖策略代码、参数、数据
    ///   代次、区间与引擎配置。前端据此显示「可复现」徽章。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_hash: Option<String>,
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
            strategy_ref: row.strategy_ref,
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
            kind: row
                .kind
                .parse::<BacktestTaskKind>()
                .unwrap_or(BacktestTaskKind::Backtest),
            error: row.error,
            lock_hash: row.lock_hash,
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
    /// The Monte-Carlo drawdown percentiles (自助法，种子写死 ⇒ 可复现).
    pub mc_dd_p50: String,
    pub mc_dd_p95: String,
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
    /// Why the position was closed —— `Signal` / `StopLoss` /
    /// `TakeProfit` / `TrailingStop` / `MaxHold`（方案 §8.2）。
    ///
    /// ★ 空 = 引擎没给（历史结果没有这个字段）。前端据此把「止损出场」
    ///   与「信号出场」**分开显示** —— 不分的话，用户看到的只是一串
    ///   没有区别的买卖。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub exit_reason: String,
}

/// Full report envelope (1:1 with the akquant adapter's BacktestReport).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestReportDto {
    pub metrics: BacktestMetricsDto,
    pub equity_curve: Vec<EquityPointDto>,
    pub holdings_summary: Value,
    pub trades: Vec<TradeRowDto>,
    pub heatmap: Value,
    /// The factor attribution —— 盈利单与亏损单的入场信号日因子均值
    /// 对比（方案 §3.8 / §11.3 的「因子归因」tab）。
    ///
    /// ★ `None` = **没算**（历史结果没有这列）—— 前端据此显示「未接入」
    ///   而不是「没有归因」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<BacktestAttributionDto>,
    /// The evidence chain —— 引擎版本 / 指标交叉校验 / **前视审计** /
    /// limitations（方案 §8.7）。
    ///
    /// ★ 前端据此渲染「疑似前视」红条与常驻的口径说明 —— 证据链不
    ///   落库就等于没有证据链。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
}

impl BacktestReportDto {
    /// Project the akquant `BacktestReport` into the wire DTO. Numbers
    /// are formatted as 4-dp strings per SPEC §11.3.
    pub fn from_report(r: &crate::services::backtest::types::BacktestReport) -> Self {
        use crate::services::backtest::types::TradeSide;
        let fmt = |v: f64| crate::services::backtest::types::metric_4dp(v);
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
                mc_dd_p50: fmt(r.metrics.mc_dd_p50),
                mc_dd_p95: fmt(r.metrics.mc_dd_p95),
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
                "by_symbol": r.holdings_summary.by_symbol,
            }),
            trades: r
                .trades
                .iter()
                .map(|t| TradeRowDto {
                    ts: t.ts,
                    code: t.code.clone(),
                    side: match t.side {
                        TradeSide::Buy => "buy".into(),
                        TradeSide::Sell => "sell".into(),
                    },
                    price: fmt(t.price),
                    qty: t.qty,
                    pnl: fmt(t.pnl),
                    commission: fmt(t.commission),
                    exit_reason: t.exit_reason.clone(),
                })
                .collect(),
            heatmap: serde_json::to_value(&r.heatmap).unwrap_or(Value::Null),
            attribution: r
                .attribution
                .as_ref()
                .map(crate::models::backtest::BacktestAttributionDto::from_attribution),
            // The evidence chain lives in the row, not in the in-memory
            // report — the loader fills it in.
            evidence: None,
        }
    }
}

/// The factor attribution on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestAttributionDto {
    pub factors: Vec<BacktestAttributionFactorDto>,
    pub wins: u32,
    pub losses: u32,
    /// What could not be attributed —— 前端逐条显示（§8.7 的纪律）。
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// One factor's attribution on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestAttributionFactorDto {
    pub factor: String,
    /// The mean value on the entry day of the winning trades (4 dp).
    pub win_mean: Option<String>,
    /// The mean value on the entry day of the losing trades (4 dp).
    pub loss_mean: Option<String>,
    /// `win_mean − loss_mean` (4 dp).
    pub delta: Option<String>,
    pub samples: u32,
}

impl BacktestAttributionDto {
    /// Project the business shape onto the wire.
    pub fn from_attribution(
        attribution: &crate::services::backtest::types::FactorAttribution,
    ) -> Self {
        use crate::services::backtest::types::metric_4dp;
        let fmt = |value: Option<f64>| value.map(metric_4dp);
        Self {
            factors: attribution
                .factors
                .iter()
                .map(|entry| BacktestAttributionFactorDto {
                    factor: entry.factor.clone(),
                    win_mean: fmt(entry.win_mean),
                    loss_mean: fmt(entry.loss_mean),
                    delta: fmt(entry.delta),
                    samples: entry.samples,
                })
                .collect(),
            wins: attribution.wins,
            losses: attribution.losses,
            skipped: attribution.skipped.clone(),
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

// ============================================================================
// M7 —— 参数优化与样本外验证（方案 §8.10）
// ============================================================================

/// The kind of a backtest task —— 方案 §8.10 的「kind 区分」。
///
/// ★ 三个 kind **共用** backtest_tasks 队列，但**结果的去向不同**：
///   backtest 的结果落 backtest_reports；optimize / walk_forward
///   的结果**只存内存**（TTL 5 分钟）+ 导出 CSV —— 一次网格搜索会产出
///   几百行「结果」，把它们塞进回测报告表就是**污染**（§8.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BacktestTaskKind {
    Backtest,
    Optimize,
    WalkForward,
}

impl BacktestTaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backtest => "backtest",
            Self::Optimize => "optimize",
            Self::WalkForward => "walk_forward",
        }
    }
}

/// ★ The kind parses through the **standard** FromStr trait —— 不写一个
///   同名的自有方法（clippy::should_implement_trait）：名字一样却不是同一
///   个东西，最容易让人以为能直接 str::parse。
impl std::str::FromStr for BacktestTaskKind {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "backtest" => Ok(Self::Backtest),
            "optimize" => Ok(Self::Optimize),
            "walk_forward" => Ok(Self::WalkForward),
            other => Err(AppError::Internal(format!(
                "unknown backtest task kind {other}"
            ))),
        }
    }
}

/// POST /backtest/optimize —— 参数优化的请求（方案 §8.10）。
///
/// ★ 回测本身的字段（策略、区间、费用……）**原样复用**
///   CreateBacktestRequest —— 优化就是「同一件事跑很多遍」，多出来的
///   只有网格、目标与折数。
#[derive(Debug, Clone, Deserialize)]
pub struct OptimizeRequest {
    #[serde(flatten)]
    pub base: CreateBacktestRequest,
    /// The parameter grid —— {param: [v1, v2, ...]}。
    pub grid: std::collections::BTreeMap<String, Vec<Value>>,
    /// The objective —— 白名单见 services::backtest::optimize。
    pub objective: String,
    /// The number of the validation windows (K) —— 2..6，默认 4。
    #[serde(default)]
    pub k_folds: Option<usize>,
}

/// POST /backtest/walk-forward —— 滚动样本外的请求（方案 §8.10）。
#[derive(Debug, Clone, Deserialize)]
pub struct WalkForwardRequest {
    #[serde(flatten)]
    pub base: CreateBacktestRequest,
    /// The parameter grid —— 同上。
    pub grid: std::collections::BTreeMap<String, Vec<Value>>,
    /// The objective —— 同上。
    pub objective: String,
    /// The training window (natural days) —— 默认 252。
    #[serde(default)]
    pub train_days: Option<i64>,
    /// The test window (natural days) —— 默认 63。
    #[serde(default)]
    pub test_days: Option<i64>,
    /// The step between two folds (natural days) —— 默认 63。
    #[serde(default)]
    pub step_days: Option<i64>,
}

/// One validation window —— 运行前给用户的**预览**（§8.10）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowDto {
    pub index: usize,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// The preview of a parameter-optimization run —— 建任务时同步返回。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizePreview {
    pub objective: String,
    pub k_folds: usize,
    /// The validation windows —— 运行前就能看到「要打哪几段分」。
    pub windows: Vec<WindowDto>,
    /// How many parameter combinations the grid holds.
    pub grid_size: usize,
    /// How many backtest runs the whole job takes.
    pub total_runs: usize,
}

/// One scored parameter combination —— 优化结果的一行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CombinationDto {
    /// The parameter overrides.
    pub params: std::collections::BTreeMap<String, Value>,
    /// The signature —— 收敛度与高原判据用它比对。
    pub signature: String,
    /// 0.6 × median + 0.4 × worst。
    pub robust_score: f64,
    pub median: f64,
    pub worst: f64,
    pub total_trades: u32,
    /// 交易数不足 —— **降序垫底但不剔除**（§8.10）。
    pub insufficient_trades: bool,
    /// The objective's value per window.
    pub window_values: Vec<f64>,
    /// The total return per window.
    pub window_returns: Vec<f64>,
}

/// The result of a parameter optimization —— 方案 §8.10。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizeResult {
    pub task_id: Uuid,
    pub objective: String,
    pub k_folds: usize,
    pub windows: Vec<WindowDto>,
    /// The champion —— 稳健分最高的那一组参数。
    pub champion: Option<CombinationDto>,
    /// Every combination, ranked.
    pub combinations: Vec<CombinationDto>,
    /// plateau（高原，稳） / isolated_peak（孤立峰，过拟合警报）/
    /// unknown。
    pub plateau: String,
    /// unanimous / majority / scattered —— 各窗冠军是否一致。
    pub convergence: String,
    /// 冠军相对「每窗各自取最优」的差距 —— 越大越像**拟合了噪声**。
    pub degradation: f64,
    pub total_runs: usize,
    /// How many combinations were pushed to the bottom by the trade gate.
    pub insufficient_trades: usize,
    pub limitations: Vec<String>,
    /// When the in-memory copy expires (§8.10 的 5 分钟 TTL)。
    pub expires_at: DateTime<Utc>,
}

/// One walk-forward fold —— 方案 §8.10。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalkForwardFoldDto {
    pub index: usize,
    pub train_start: NaiveDate,
    pub train_end: NaiveDate,
    /// train_end + 1 —— 防泄漏的硬约定。
    pub test_start: NaiveDate,
    pub test_end: NaiveDate,
    /// The parameters the training window picked.
    pub best_params: std::collections::BTreeMap<String, Value>,
    pub best_signature: String,
    /// The objective's value inside the training window (in-sample).
    pub is_score: f64,
    /// The objective's value inside the test window (out-of-sample).
    pub oos_score: f64,
    /// The test window's total return —— **复利复利**用的是它。
    pub oos_return: f64,
    /// The closed trades inside the test window.
    pub oos_trades: u32,
    /// Whether the fold is mixed into the compounded return ——
    /// 交易数不足 10 的折**跳过**（§8.10）。
    pub included: bool,
}

/// The result of a walk-forward run —— 方案 §8.10。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalkForwardResult {
    pub task_id: Uuid,
    pub objective: String,
    pub folds: Vec<WalkForwardFoldDto>,
    /// ∏(1 + r_i) − 1 —— 只乘**入选**的折。
    pub compounded_oos_return: f64,
    /// norm(mean IS) − norm(mean OOS)。
    pub degradation: f64,
    /// stable / drifting —— 参数漂移徽章。
    pub parameter_drift: String,
    /// 「采用最新折参数」—— 前端一键写进 override。
    pub adopted_params: std::collections::BTreeMap<String, Value>,
    pub included_folds: usize,
    pub skipped_folds: usize,
    pub limitations: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

/// The payload of an optimization result —— 两种 kind 两种结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptimizationPayload {
    Optimize(OptimizeResult),
    WalkForward(WalkForwardResult),
}

/// GET /backtest/optimize/:id —— 任务状态 + 结果。
#[derive(Debug, Clone, Serialize)]
pub struct OptimizeEnvelope {
    pub task_id: Uuid,
    pub kind: BacktestTaskKind,
    pub status: BacktestStatus,
    pub progress: u8,
    pub error: Option<String>,
    /// None while the job is still running or after the TTL expired.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<OptimizationPayload>,
    /// When the in-memory copy expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// POST /backtest/optimize 的响应 —— 任务 id + 验证窗预览。
#[derive(Debug, Clone, Serialize)]
pub struct OptimizeQueuedResponse {
    pub task_id: Uuid,
    pub status: BacktestStatus,
    /// The validation-window preview —— 运行前就能看到（§8.10）。
    pub preview: OptimizePreview,
}
