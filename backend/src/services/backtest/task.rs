//! The backtest task orchestration — 方案 §8.9.
//!
//! ★ **三处断点**（本模块就是它们的修复点）：
//!   ① 真实 `daily_bars` 装载（`data.rs`）—— 删掉 InProcessEngine 的
//!      合成随机游走；
//!   ② 候选集合来自策略（`candidates.rs`）—— 不再写死 5 只票；
//!   ③ `strategy_ref` 让**文件策略**也能建任务（`models::backtest::StrategyRef`）。
//!
//! ★ **失败不许降级**（§7.2 第三条）：运行时不可用 / 超时 / 策略抛异常，
//!   一律 502 `upstream.strategy_runtime`，任务标记 `failed`。
//!   **绝不**写一份「零成交的报告」—— 那等于告诉用户「没信号」。
//!
//! ★ **指标以 Rust 侧为准**（§8.5）：引擎给的数只用来交叉校验；
//!   差异进 `evidence_json`，不覆盖我们的口径。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::{watch, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::adapters::strategy_runtime::StrategyRuntime;
use crate::error::{AppError, AppResult};
use crate::models::backtest::{CreateBacktestRequest, StrategyRef, StrategyRefKind};
use crate::models::market::PriceBasis;
use crate::services::backtest::attribution;
use crate::services::backtest::audit::{self, AuditRunner};
use crate::services::backtest::candidates;
use crate::services::backtest::data;
use crate::services::backtest::engine::{BacktestEngine, EngineBar, EngineSpec};
use crate::services::backtest::engine_run;
use crate::services::backtest::flight::{Done, Flight, Outcome, Slot, SlotState};
use crate::services::backtest::metrics;
use crate::services::backtest::rules;
use crate::services::backtest::spec;
use crate::services::backtest::types::BacktestReport;
use crate::services::strategy::data::MarketData;
use crate::services::strategy::registry::Registry;
use crate::services::strategy::types::{Params, StrategyDefinition, StrategySource};

/// The dependencies one backtest run needs.
#[derive(Clone)]
pub struct RunDeps {
    /// The engine — the only implementation is the AKQuant adapter.
    pub engine: Arc<dyn BacktestEngine>,
    /// The Python runtime that evaluates the `.py` strategy.
    pub runtime: Arc<dyn StrategyRuntime>,
    /// The file strategy registry.
    pub strategies: Arc<RwLock<Registry>>,
    /// The root of the strategy carriers (`STRATEGY_DIR`).
    pub strategy_root: PathBuf,
    /// Whether the **lookahead audit** runs (§8.7).
    ///
    /// ★ 关掉时证据链里会记明「审计已关闭」—— **不许静默跳过**：
    ///   一条没跑的审计不能被当成「审计通过」。
    pub lookahead_audit: bool,
    /// The **task** budget —— 主回测的硬超时（方案 §8.6 第 4 条）。
    ///
    /// ★ **前视审计不计入**这个预算：正式回测要额外跑 3 次，总成本约
    ///   4 倍，900s 很可能不够。
    pub task_timeout: Duration,
    /// The resource guards of one run (方案 §8.6 第 3 条).
    pub limits: Limits,
    /// The in-memory store of the optimization results (§8.10).
    ///
    /// ★ 优化结果**只存内存**（TTL 5 分钟）+ 导出 CSV，**不落**
    ///   backtest_reports —— 一次网格搜索几百行「结果」，落库就是污染。
    pub optimize_store: Arc<crate::services::backtest::optimize_store::OptimizeStore>,
}

/// The strategy a run resolved to.
#[derive(Debug, Clone)]
pub struct ResolvedStrategy {
    /// The declaration the Rust side parsed out of the carrier.
    pub def: StrategyDefinition,
    /// The effective parameters (the defaults + the user's overrides).
    pub params: Params,
    /// The `.py` source — the carrier (§7.0).
    pub code: String,
    /// How the run referred to it.
    pub reference: StrategyRef,
}

/// The memory guard — how many (symbol, date) cells one run may load.
///
/// ★ §8.6 的「内存闸」：5000 票 × 1250 日 = 625 万格，面板是
///   `Vec<Option<f64>>` —— 每列 50MB，每列都撑不住。超了**直接报错**
///   并让用户缩小股票池，**不许**静默截断（截断会让「回测的是哪段
///   数据」变得不可知）。
pub const MAX_PANEL_CELLS: usize = 2_600_000;

/// The **resource guards** of one run (方案 §8.6 第 3 条).
///
/// ★ 三条护栏是**一条联合条件**，单看任何一条都不够：
///   - `max_trading_days` —— 区间护栏（`end − start ≤ 500 交易日`）；
///   - `max_universe` —— 票池上限（`≤ 5200` 只）；
///   - `max_panel_rows` —— 面板行数上限（标的 × 交易日）。
///
/// ★ 它们**必须自洽**：500 日 × 5200 票 = 2,600,000 —— 面板上限比它
///   紧 ⇒「允许的最大回测」被自己的护栏拒掉（§8.6 第 3 条的原文）。
///
/// ★ 超限**直接报错**（`validation.backtest_range`），**不许静默截断**：
///   截断会让「回测的是哪一段」变得不可知（§8.6 第 3 条）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The interval guard — trading days per run.
    pub max_trading_days: usize,
    /// The universe guard — symbols per run.
    pub max_universe: usize,
    /// The panel guard — (symbol, date) cells per run.
    pub max_panel_rows: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_trading_days: MAX_TRADING_DAYS,
            max_universe: MAX_UNIVERSE,
            max_panel_rows: MAX_PANEL_CELLS,
        }
    }
}

/// Resolve the strategy a run refers to.
pub async fn resolve(
    db: &PgPool,
    deps: &RunDeps,
    user_id: Uuid,
    req: &CreateBacktestRequest,
) -> AppResult<ResolvedStrategy> {
    // ★ When both are given the **file** wins — the `.py` is the source of
    //   truth (§7.0), the DB row is only a cache of its META.
    let reference = match req.strategy_ref.clone() {
        Some(reference) => reference,
        None => match req.strategy_id {
            Some(id) => StrategyRef::db(id),
            None => {
                return Err(AppError::ValidationRequired);
            }
        },
    };

    match reference.kind {
        StrategyRefKind::File => resolve_file(deps, &reference, &req.params).await,
        StrategyRefKind::Db => resolve_db(db, deps, user_id, &reference, &req.params).await,
    }
}

/// Resolve a file strategy — the id is the `.py` file's `META.id`.
async fn resolve_file(
    deps: &RunDeps,
    reference: &StrategyRef,
    overrides: &serde_json::Value,
) -> AppResult<ResolvedStrategy> {
    let registry = deps.strategies.read().await;
    let registered = registry
        .get(&reference.id)
        .ok_or(AppError::NotFoundStrategy)?;
    let def = registered.def.clone();
    drop(registry);

    let code = read_carrier(&def).ok_or_else(|| {
        AppError::UpstreamStrategyRuntime(format!("策略 {} 缺少载体源码", reference.id))
    })?;
    let params = merge_params(&def, overrides);
    Ok(ResolvedStrategy {
        def,
        params,
        code,
        reference: reference.clone(),
    })
}

/// Resolve a DB strategy — the id is the `strategy` table's uuid.
async fn resolve_db(
    db: &PgPool,
    deps: &RunDeps,
    user_id: Uuid,
    reference: &StrategyRef,
    overrides: &serde_json::Value,
) -> AppResult<ResolvedStrategy> {
    let id = Uuid::parse_str(&reference.id).map_err(|_| AppError::ValidationRequired)?;
    let row: Option<(Option<String>, Option<String>, String, serde_json::Value)> = sqlx::query_as(
        "SELECT code_path, code_sha256, name, definition FROM strategy
         WHERE id = $1 AND (owner_id IS NULL OR owner_id = $2 OR is_public = TRUE)",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy lookup: {e}")))?;
    let (code_path, _sha, _name, _definition) = row.ok_or(AppError::NotFoundStrategy)?;
    let reference_id = reference.id.clone();

    let path = code_path
        .filter(|p| !p.is_empty())
        .map(|p| deps.strategy_root.join(p))
        // ★ A DB row without a carrier is a cache of a file that is gone
        //   (the `.py` is the source of truth, §7.0). The run must fail
        //   loudly — evaluating nothing would look like「没信号」.
        .ok_or_else(|| {
            AppError::ValidationStrategyConfig(format!(
                "策略 {reference_id} 没有 `.py` 载体，无法回测 —— 载体必须是 `.py` 文件（方案 §7.0）"
            ))
        })?;
    // ★ The carrier must exist — the `.py` is the source of truth (§7.0).
    //   A DB row without a carrier is a cache of a file that is gone; the
    //   run must fail loudly instead of silently evaluating nothing.
    if !path.exists() {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {reference_id} 的载体文件不存在: {}",
            path.display()
        )));
    }
    let def =
        crate::services::strategy::registry::read_python_definition(&path, StrategySource::Custom)
            .map_err(AppError::ValidationStrategyConfig)?;
    let code = read_carrier(&def).ok_or_else(|| {
        AppError::UpstreamStrategyRuntime(format!("策略 {} 缺少载体源码", reference.id))
    })?;
    let params = merge_params(&def, overrides);
    Ok(ResolvedStrategy {
        def,
        params,
        code,
        reference: reference.clone(),
    })
}

/// The effective parameters — the declared defaults + the user's overrides.
///
/// ★ 参数与因子的耦合（AGENTS.md）：策略参数 id 与因子参数名**同名**时，
///   该参数喂给这个因子；**已解析**的因子 id 自带口径，策略参数不覆盖它。
fn merge_params(def: &StrategyDefinition, overrides: &serde_json::Value) -> Params {
    effective_params(def, overrides, &BTreeMap::new())
}

/// The effective parameters —— the declared defaults + the user's
/// overrides + **one grid combination**（方案 §8.10）。
///
/// ★ 三层覆盖的顺序是**写死**的：默认值 → 用户的基础覆盖 → 网格的这一
///   组。后者覆盖前者 —— 否则「网格里改了某个参数」根本不会生效，
///   而结果看起来仍然「有稳健分」，那是**假的**。
pub fn effective_params(
    def: &StrategyDefinition,
    overrides: &serde_json::Value,
    extra: &BTreeMap<String, serde_json::Value>,
) -> Params {
    let mut params = def.default_params();
    if let Some(map) = overrides.as_object() {
        for (key, value) in map {
            params.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in extra {
        params.insert(key.clone(), value.clone());
    }
    params
}

/// Read the carrier file of a definition.
fn read_carrier(def: &StrategyDefinition) -> Option<String> {
    let path = def.code_path.as_ref()?;
    std::fs::read_to_string(path).ok()
}

// ============================================================================
// The universe — 股票池.
// ============================================================================

/// The codes one run tests.
///
/// ★ **不写死 5 只票**（§8.9 的「修复 ②」）：股票池来自请求；请求没给
///   就用**用户的自选股**（用户自己挑的池子，有界且可解释）；自选股
///   为空才退回「全市场」，而全市场会被内存闸拦住。
pub async fn resolve_universe(
    db: &PgPool,
    user_id: Uuid,
    req: &CreateBacktestRequest,
    limits: &Limits,
) -> AppResult<Vec<String>> {
    if !req.universe.is_empty() {
        let mut codes: Vec<String> = req
            .universe
            .iter()
            .map(|code| bare_of(code))
            .filter(|code| !code.is_empty())
            .collect();
        codes.sort();
        codes.dedup();
        guard_universe(codes.len(), limits)?;
        return Ok(codes);
    }

    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT code FROM watchlist WHERE user_id = $1 ORDER BY code")
            .bind(user_id)
            .fetch_all(db)
            .await
            .map_err(|e| AppError::Internal(format!("load watchlist: {e}")))?;
    let codes: Vec<String> = rows.into_iter().map(|(code,)| code).collect();
    guard_universe(codes.len(), limits)?;
    Ok(codes)
}

/// The universe guard (方案 §8.6 第 3 条) —— **纯函数**。
///
/// ★ 超了**直接报错**，让用户缩小股票池 —— 不许静默截断（截断会让
///   「回测的是哪一段」变得不可知）。
fn guard_universe(size: usize, limits: &Limits) -> AppResult<()> {
    if size > limits.max_universe {
        return Err(AppError::BacktestRangeTooLarge(format!(
            "股票池 {size} 只，超过上限 {} —— 请缩小股票池或缩短区间",
            limits.max_universe
        )));
    }
    Ok(())
}

/// The **universe** cap (方案 §8.6 第 3 条) —— 默认值（可由
/// `BACKTEST_MAX_UNIVERSE` 覆盖，真实上限走 `Limits.max_universe`）。
///
/// ★ 5000 票 × 1250 日 = 625 万格 —— 面板撑不住。与「区间护栏」是
///   **一条联合条件**（区间交易日 × 票池 ≤ MAX_PANEL_CELLS）：单看
///   票池或单看区间都不够。
pub const MAX_UNIVERSE: usize = 5_200;

/// The **interval** cap (方案 §8.6 第 3 条) —— 默认值（可由
/// `BACKTEST_MAX_TRADING_DAYS` 覆盖，真实上限走 `Limits.max_trading_days`）。
pub const MAX_TRADING_DAYS: usize = 500;

/// The single-flight key (方案 §8.6 第 2 条).
///
/// ★ 键**必须**覆盖「哪份代码」与「哪份数据」：
///   - 规范化后的请求（含参数、区间、口径、锚点）；
///   - **解析后**的票池（请求里票池为空 = 用户的自选股 —— 用请求的
///     原文会把两个不同用户的自选股算成同一个键）；
///   - 策略代码的 sha256；
///   - 数据代次。
///     少覆盖一项，就会出现「代码变了却复用了旧结果」—— 那比不单飞更糟。
///
/// ★ `force` 掺在键里 ⇒ `force=true` 的请求**永远**自己跑。
pub fn job_key(
    req: &CreateBacktestRequest,
    universe: &[String],
    code_sha256: Option<&str>,
    revisions: &BTreeMap<String, i64>,
) -> String {
    let payload = json!({
        "request": req,
        "universe": universe,
        "code_sha256": code_sha256,
        "revisions": revisions,
        "force": req.force,
    });
    spec::sha256_of(&spec::canonical_json(&payload))
}

/// The bare 6-digit ticker of any spelling.
fn bare_of(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return trimmed.to_string();
    }
    if trimmed.len() >= 8 {
        if let Some(rest) = trimmed.get(2..8) {
            if rest.chars().all(|c| c.is_ascii_digit()) {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

// ============================================================================
// The engine spec.
// ============================================================================

/// Build the engine configuration — **every knob explicit** (§8.3.2).
pub fn build_spec(req: &CreateBacktestRequest) -> EngineSpec {
    let preset = rules::fee_preset(rules::Venue::Main);
    let broker_commission = parse_f64(&req.cost.commission).unwrap_or(preset.broker_commission);
    let stamp_tax = parse_f64(&req.cost.stamp_tax).unwrap_or(preset.stamp_tax);
    let slippage = parse_f64(&req.cost.slippage).unwrap_or(0.0005);

    EngineSpec {
        initial_cash: parse_f64(&req.initial_cash).unwrap_or(1_000_000.0),
        // 经手费与监管费在 AKQuant 里没有独立参数 —— 合并进佣金率，
        // 但**分解明细**仍在 rules.rs 里按 venue 存（§8.3.2）。
        commission_rate: broker_commission + preset.handling_fee + preset.regulatory_fee,
        stamp_tax_rate: stamp_tax,
        transfer_fee_rate: preset.transfer_fee,
        min_commission: preset.min_commission,
        // ★ 滑点必须是 dict —— 裸数字会让 AKQuant 抛 TypeError（§8.3.2）。
        slippage: json!({ "type": "percent", "value": slippage }),
        top_n: req.max_holdings as usize,
        weight_mode: match req.weight_method.as_str() {
            "signal" => "score".to_string(),
            _ => "equal".to_string(),
        },
        enforce_price_limit: true,
        price_limit_mode: "strict".to_string(),
        t_plus_one: true,
        lot_size: 100,
        exit_on_last_bar: true,
        // ★★ 最容易静默毁掉净值的一条（§8.11.3 #7 / P7 探针）：
        //   `true` 会把「没入选的持仓」**每天**清仓 —— 「持有到出场信号」
        //   的策略会退化成「每日换仓」，净值完全不同而且**不报错**。
        liquidate_unmentioned: false,
        days_per_year: 252,
        risk_free_rate: 0.0,
        timezone: "Asia/Shanghai".to_string(),
        // ── The risk config（比例）──
        // ★ Rust 侧只传**比例**并校验它，**不**做「比例 → 价格」的换算：
        //   触发价依赖**成交价**，而成交价只有引擎知道 —— 换算在胶水侧
        //   （`akquant_engine.py::_stop_trigger`）。两侧各算一次必然对不上
        //   （§7.2 的同款纪律）。
        stop_loss_pct: parse_f64(&req.stop_loss_pct).unwrap_or(0.0),
        take_profit_pct: parse_f64(&req.take_profit_pct).unwrap_or(0.0),
        trailing_stop_pct: parse_f64(&req.trailing_stop_pct).unwrap_or(0.0),
        max_hold_days: req.max_hold_days.max(0) as i64,
    }
}

/// Parse a decimal string — `None` for anything unparsable.
/// The effective price basis of the **signal** side —— 方案 §8.3.2。
///
/// ★ 请求里是字符串（wire），这里解析成**契约枚举**。拼错的值在
///   `validate()` 阶段就被拒了（400 validation.price_basis）——
///   静默变成别的口径比报错坏得多。
pub fn effective_price_basis(req: &CreateBacktestRequest) -> PriceBasis {
    PriceBasis::parse(&req.price_basis).unwrap_or(PriceBasis::Qfq)
}

/// The effective anchor of the qfq projection —— 缺省 = 区间末日（§8.2）。
pub fn effective_price_anchor(req: &CreateBacktestRequest) -> NaiveDate {
    req.price_anchor_date.unwrap_or(req.end_date)
}

fn parse_f64(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

// ============================================================================
// The run spec.
// ============================================================================

/// Build the run spec —— the fingerprint of the run (§8.2).
///
/// ★ **只写真正生效的东西**：策略面板当前用的是**未复权**的价
///   （复权链路还没有接进回测面板），所以 price_basis 写 Raw。
///   写 Qfq 会在证据链里留下一条「有字段但没生效」的假象（§18.16.9）。
async fn build_run_spec(
    db: &PgPool,
    req: &CreateBacktestRequest,
    resolved: &ResolvedStrategy,
    universe: &[String],
    engine_spec: &EngineSpec,
    signals: &crate::services::strategy::signal::SignalSet,
) -> AppResult<spec::RunSpec> {
    // ★ **信号侧的价格口径**进 lock_hash（§8.2）：换口径 / 换锚点就是
    //   换价，换价就是换结果 —— 旧结果不可直接复用。
    let data = spec::DataLock::load(
        db,
        universe,
        req.start_date,
        req.end_date,
        effective_price_basis(req),
        effective_price_anchor(req),
    )
    .await?;
    let strategy = spec::StrategySnapshot::of(
        &resolved.def.id,
        resolved.def.code_sha256.as_deref().unwrap_or_default(),
        resolved.def.execution_backend,
        &resolved.params,
        resolved
            .def
            .code_path
            .as_ref()
            .map(|p| p.display().to_string()),
        // ★ 信号的指纹进 lock_hash（§8.2）：信号改了就是另一次运行。
        &signals.fingerprint(),
    );
    Ok(spec::RunSpec::new(
        SEMANTICS_VERSION,
        strategy,
        data,
        engine_spec.clone(),
    ))
}

// ============================================================================
// The audit chain.
// ============================================================================

/// The chain one audit rerun goes through —— **整条链**（§8.7）。
///
/// ★ 只重跑引擎是自欺：策略的因子在 Rust 侧算、掩码在 Python 侧算
///   —— 「策略偷看未来」只有重算因子与掩码才看得出来。
struct ChainRunner<'a> {
    runtime: &'a dyn StrategyRuntime,
    engine: &'a dyn BacktestEngine,
    def: &'a StrategyDefinition,
    params: &'a Params,
    spec: &'a EngineSpec,
    /// The signals the strategy references (方案 §7.1) —— the audit
    /// reruns the **whole** chain, and the signals are part of it.
    signals: &'a crate::services::strategy::signal::SignalSet,
    /// The industry board of every instrument (§8.5 的行业暴露).
    boards: &'a std::collections::HashMap<String, String>,
}

#[async_trait]
impl AuditRunner for ChainRunner<'_> {
    async fn rerun(&self, market: MarketData, bars: Vec<EngineBar>) -> AppResult<BacktestReport> {
        let (panel, entry, exit, _fired) =
            crate::services::strategy::engine::evaluate_python_masks(
                self.runtime,
                &market,
                self.def,
                self.params,
                self.signals,
            )
            .await?;
        let matrix = candidates::build(
            &panel,
            &entry,
            exit.as_ref(),
            &self.def.scoring,
            &self.def.scoring_directions,
            self.spec.top_n,
        )?;
        let run =
            engine_run::run(self.engine, &bars, &matrix.signals, self.spec, self.boards).await?;
        Ok(run.report)
    }
}

// ============================================================================
// The worker.
// ============================================================================

/// The progress steps of a run — the frontend polls them.
const PROGRESS_RESOLVED: i32 = 20;
const PROGRESS_DATA: i32 = 45;
const PROGRESS_MASK: i32 = 65;
const PROGRESS_CANDIDATES: i32 = 75;
const PROGRESS_ENGINE: i32 = 90;
const PROGRESS_AUDIT: i32 = 96;

/// The in-process handles one worker needs (方案 §8.6).
///
/// ★ 成组传 —— 这四样是**同一条链**上的东西（预算 / 取消 / 单飞），
///   散着传迟早会传错顺序（编译器不拦「预算传成取消」这种事）。
pub struct RunHandles {
    /// The single-flight registry —— 结果发布到 slot。
    pub flight: Arc<Flight>,
    /// This run's slot in the registry.
    pub slot: Slot,
    /// The cancellation signal.
    pub cancel: CancellationToken,
    /// The task's time budget (§8.6 第 4 条).
    pub budget: Duration,
}

/// The background worker — drives one task from queued to success/failed.
///
/// ★ 三样进程内的东西挂在这条链上（方案 §8.6）：
///   - **预算**：主回测跑在 budget 里 —— **前视审计不计入**（第 4 条）；
///   - **取消**：每个检查点看 cancel —— 用户点「停止」就收工（第 1 条）；
///   - **单飞**：结果发布到 slot，后来的请求搭车或复用（第 2 条）。
pub async fn run_worker(
    db: PgPool,
    deps: RunDeps,
    user_id: Uuid,
    task_id: Uuid,
    req: CreateBacktestRequest,
    handles: RunHandles,
) {
    let RunHandles {
        flight,
        slot,
        cancel,
        budget,
    } = handles;
    // 1. Flip to running —— **除非**它已经被取消了（取消先到的那一边赢）。
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'running', started_at = $2, progress = 0
         WHERE id = $1 AND status = 'queued'",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(&db)
    .await;

    // 2. The main phase —— 在**预算**里。
    let main = match tokio::time::timeout(
        budget,
        main_phase(&db, &deps, user_id, task_id, &req, &cancel, &slot),
    )
    .await
    {
        Ok(Ok(main)) => main,
        Ok(Err(PhaseStop::Failed(err))) => {
            fail_task(&db, task_id, user_id, &err).await;
            flight
                .finish(
                    &slot,
                    Outcome::Failed {
                        code: err.code().to_string(),
                        message: err.to_string(),
                    },
                )
                .await;
            return;
        }
        Ok(Err(PhaseStop::Cancelled)) => {
            mark_cancelled(&db, task_id).await;
            flight.finish(&slot, Outcome::Cancelled).await;
            return;
        }
        Err(_) => {
            // ★ 超时 = **时间预算用完**，不是「策略错了」—— 单独的码。
            let err = AppError::BacktestTimeout;
            fail_task(&db, task_id, user_id, &err).await;
            flight
                .finish(
                    &slot,
                    Outcome::Failed {
                        code: err.code().to_string(),
                        message: err.to_string(),
                    },
                )
                .await;
            return;
        }
    };

    // 3. The lookahead audit (§8.7) —— **不计入**任务预算（§8.6 第 4 条）。
    //
    //   ★ 正式回测要额外跑 3 次（截断 / 扰动 / 重复），总成本约 4 倍，
    //   900s 很可能不够 —— 所以审计在预算**之外**。
    //   ★ 审计失败**只打标**（suspected_lookahead），**不推翻主结果**。
    set_progress(&db, task_id, PROGRESS_AUDIT).await;
    slot.progress(PROGRESS_AUDIT as u8);
    let lookahead = if deps.lookahead_audit {
        let runner = ChainRunner {
            runtime: deps.runtime.as_ref(),
            engine: deps.engine.as_ref(),
            def: &main.resolved.def,
            params: &main.resolved.params,
            spec: &main.engine_spec,
            signals: &main.signals,
            boards: &main.ctx.boards,
        };
        match audit::run(&runner, &main.ctx.market, &main.ctx.bars, &main.report).await {
            Ok(audit) => audit,
            Err(err) => audit::LookaheadAudit::failed(&format!("前视审计未能完成: {err}")),
        }
    } else {
        // ★ 关掉了就说关掉了 —— 一条**没跑**的审计不能被当成「审计通过」。
        audit::LookaheadAudit::skipped("前视审计已被配置项 BACKTEST_LOOKAHEAD_AUDIT 关闭")
    };

    // 4. Persist —— 报告行 + 成功状态 + 站内通知。
    let done = build_done(&main, &lookahead, &req);
    persist_done(&db, task_id, user_id, &done).await;

    // 5. Publish —— 后来的请求搭车或复用（§8.6 第 2 条）。
    flight.finish(&slot, Outcome::Done(Box::new(done))).await;
}

/// Why a phase stopped.
enum PhaseStop {
    /// It failed.
    Failed(AppError),
    /// The user cancelled it (§8.6 第 1 条).
    Cancelled,
}

/// The main phase's product —— 审计与落库都要用它。
///
/// ★ 拆成两段只有一个原因：**前视审计不计入任务预算**（§8.6 第 4 条）。
struct Main {
    resolved: ResolvedStrategy,
    engine_spec: EngineSpec,
    signals: crate::services::strategy::signal::SignalSet,
    ctx: data::DataCtx,
    report: BacktestReport,
    run: engine_run::EngineRun,
    entries: usize,
    exits: usize,
    lock_hash: String,
    spec_json: serde_json::Value,
}

/// The main phase —— 解析 → 数据 → 掩码 → 候选 → 撮合 → 指纹。
///
/// ★ 每个昂贵阶段**之前**都看一眼取消信号 —— 用户点了「停止」，
///   就不该再开一次 Python 子进程。
async fn main_phase(
    db: &PgPool,
    deps: &RunDeps,
    user_id: Uuid,
    task_id: Uuid,
    req: &CreateBacktestRequest,
    cancel: &CancellationToken,
    slot: &Slot,
) -> Result<Main, PhaseStop> {
    // 1. Resolve the strategy.
    let resolved = resolve(db, deps, user_id, req)
        .await
        .map_err(PhaseStop::Failed)?;
    set_progress(db, task_id, PROGRESS_RESOLVED).await;
    slot.progress(PROGRESS_RESOLVED as u8);
    check_cancel(cancel)?;

    // 2. The universe.
    let universe = resolve_universe(db, user_id, req, &deps.limits)
        .await
        .map_err(PhaseStop::Failed)?;

    // 3. The real market data.
    let ctx = data::load(
        db,
        &universe,
        req.start_date,
        req.end_date,
        &data::LoadSpec {
            asset_types: &resolved.def.asset_types,
            price_basis: effective_price_basis(req),
            price_anchor_date: effective_price_anchor(req),
            limits: &deps.limits,
        },
    )
    .await
    .map_err(PhaseStop::Failed)?;
    set_progress(db, task_id, PROGRESS_DATA).await;
    slot.progress(PROGRESS_DATA as u8);
    check_cancel(cancel)?;

    // 4. The signals —— resolved **first** (方案 §7.1): a strategy that
    //    references a signal nobody can see must fail loudly, not run
    //    without it.
    let signals = crate::services::strategy::signal::resolve_for(db, &resolved.def)
        .await
        .map_err(PhaseStop::Failed)?;

    // 5. The strategy masks —— the Python sidecar evaluates the carrier.
    let (panel, entry, exit, _fired) = crate::services::strategy::engine::evaluate_python_masks(
        deps.runtime.as_ref(),
        &ctx.market,
        &resolved.def,
        &resolved.params,
        &signals,
    )
    .await
    .map_err(PhaseStop::Failed)?;
    set_progress(db, task_id, PROGRESS_MASK).await;
    slot.progress(PROGRESS_MASK as u8);
    check_cancel(cancel)?;

    // 6. The candidate sets —— the Rust scoring kernel.
    let matrix = candidates::build(
        &panel,
        &entry,
        exit.as_ref(),
        &resolved.def.scoring,
        &resolved.def.scoring_directions,
        req.max_holdings as usize,
    )
    .map_err(PhaseStop::Failed)?;
    set_progress(db, task_id, PROGRESS_CANDIDATES).await;
    slot.progress(PROGRESS_CANDIDATES as u8);
    check_cancel(cancel)?;

    // 7. The engine.
    let mut engine_spec = build_spec(req);
    // ★ max_hold_days = 0 = 用策略自己声明的 MAX_HOLD_DAYS（§7.0 的
    //   契约常量）；请求里给了就以请求为准（用户的显式选择）。
    if engine_spec.max_hold_days == 0 {
        engine_spec.max_hold_days = resolved.def.max_hold_days.unwrap_or(0).max(0);
    }
    let run = engine_run::run(
        deps.engine.as_ref(),
        &ctx.bars,
        &matrix.signals,
        &engine_spec,
        &ctx.boards,
    )
    .await
    .map_err(PhaseStop::Failed)?;
    set_progress(db, task_id, PROGRESS_ENGINE).await;
    slot.progress(PROGRESS_ENGINE as u8);

    // 8. The factor attribution + the per-symbol breakdown (方案 §3.8 /
    //     §11.3 的「因子归因」与「分标的」).
    //
    // ★ 归因的因子值来自**面板**（Rust 侧物化好的列）—— 策略不得重算
    //   因子（§7.2 第五条）。配对用 metrics::round_trips —— 与报告里的
    //   胜率**同一份**口径。
    let trips = metrics::round_trips(&run.report.trades);
    let scoring_factors: Vec<String> = resolved.def.scoring.keys().cloned().collect();
    let mut report = run.report.clone();
    report.attribution = Some(attribution::compute(
        &panel,
        &matrix.signals,
        &trips,
        &scoring_factors,
    ));
    report.holdings_summary.by_symbol = metrics::by_symbol(&run.report.trades);

    // 9. The run spec —— the fingerprint of the run (§8.2).
    //
    // ★ lock_hash 必须覆盖「跑的是哪份代码」与「跑的是哪份数据」：
    //   .py 是可执行代码，数据会换代 —— 少覆盖一项，就有一类
    //   「结果变了但说不清为什么」的场景（§8.2 / §14）。
    let run_spec = build_run_spec(db, req, &resolved, &universe, &engine_spec, &signals)
        .await
        .map_err(PhaseStop::Failed)?;
    let lock_hash = run_spec.lock_hash();
    let _ = sqlx::query("UPDATE backtest_tasks SET lock_hash = $2 WHERE id = $1")
        .bind(task_id)
        .bind(&lock_hash)
        .execute(db)
        .await;

    // ★ spec_json **就是** RunSpec（§8.2）：不多不少。
    let mut spec_json = run_spec.canonical();
    if let serde_json::Value::Object(map) = &mut spec_json {
        map.insert("lock_hash".to_string(), json!(lock_hash));
        map.insert("strategy_ref".to_string(), json!(resolved.reference));
    }

    Ok(Main {
        resolved,
        engine_spec,
        signals,
        ctx,
        report,
        run,
        entries: matrix.entries,
        exits: matrix.exits,
        lock_hash,
        spec_json,
    })
}

/// Look at the cancellation signal —— 用户点了「停止」就收工。
fn check_cancel(cancel: &CancellationToken) -> Result<(), PhaseStop> {
    if cancel.is_cancelled() {
        Err(PhaseStop::Cancelled)
    } else {
        Ok(())
    }
}

/// 报告 + 证据链 —— **可以落库**的东西（§8.2 / §8.7）。
fn build_done(main: &Main, lookahead: &audit::LookaheadAudit, req: &CreateBacktestRequest) -> Done {
    let evidence = json!({
        "engine_version": main.run.engine_version,
        "engine_metrics": main.run.engine_metrics,
        "metric_mismatches": main.run.mismatches,
        "metrics_skipped": main.run.skipped,
        "cross_check": engine_run::cross_check_summary(&main.run),
        "semantics_version": SEMANTICS_VERSION,
        "symbols": data::symbols_of(&main.ctx),
        "dates": main.ctx.dates.len(),
        "entries": main.entries,
        "exits": main.exits,
        "no_reference_price_days": main.ctx.no_reference_price_days,
        "strategy_code_sha256": main.resolved.def.code_sha256,
        "lock_hash": main.lock_hash,
        // ★ The lookahead audit (§8.7) —— 前端据此渲染红条。
        "lookahead_audit": lookahead,
        "limitations": limitations(req, &main.ctx, lookahead),
    });
    Done {
        report: main.report.clone(),
        evidence,
        spec_json: main.spec_json.clone(),
        lock_hash: main.lock_hash.clone(),
        strategy_name: main.resolved.def.name.clone(),
    }
}

/// 落库 —— 报告行 + 成功状态 + 站内通知。
///
/// ★ 状态更新带 AND status <> 'cancelled'：**取消先到的那一边赢** ——
///   一个被取消的任务不能又变成「成功」。
async fn persist_done(db: &PgPool, task_id: Uuid, user_id: Uuid, done: &Done) {
    let report_dto = crate::models::backtest::BacktestReportDto::from_report(&done.report);
    let metrics = serde_json::to_value(&report_dto.metrics).unwrap_or_else(|_| json!({}));
    let equity_curve = serde_json::to_value(&report_dto.equity_curve).unwrap_or_else(|_| json!([]));
    let trades = serde_json::to_value(&report_dto.trades).unwrap_or_else(|_| json!([]));
    let holdings = report_dto.holdings_summary.clone();
    let heatmap = report_dto.heatmap.clone();
    let attribution_json =
        serde_json::to_value(&report_dto.attribution).unwrap_or_else(|_| json!(null));

    // ★ 报告行也带同样的守卫：被取消的任务**不留报告** ——
    //   留一份「其实跑完了」的报告，与「已取消」自相矛盾。
    let insert = sqlx::query(
        "INSERT INTO backtest_reports
         (task_id, metrics, equity_curve, holdings_summary, trades, heatmap,
          attribution, spec_json, evidence_json, semantics_version, engine_id)
         SELECT $1, $2::jsonb, $3::jsonb, $4::jsonb, $5::jsonb, $6::jsonb,
                $7::jsonb, $8::jsonb, $9::jsonb, $10, $11
         WHERE EXISTS (
             SELECT 1 FROM backtest_tasks
             WHERE id = $1 AND status <> 'cancelled'
         )
         ON CONFLICT (task_id) DO UPDATE
         SET metrics = EXCLUDED.metrics,
             equity_curve = EXCLUDED.equity_curve,
             holdings_summary = EXCLUDED.holdings_summary,
             trades = EXCLUDED.trades,
             heatmap = EXCLUDED.heatmap,
             attribution = EXCLUDED.attribution,
             spec_json = EXCLUDED.spec_json,
             evidence_json = EXCLUDED.evidence_json,
             semantics_version = EXCLUDED.semantics_version,
             engine_id = EXCLUDED.engine_id",
    )
    .bind(task_id)
    .bind(&metrics)
    .bind(&equity_curve)
    .bind(&holdings)
    .bind(&trades)
    .bind(&heatmap)
    .bind(&attribution_json)
    .bind(&done.spec_json)
    .bind(&done.evidence)
    .bind(SEMANTICS_VERSION)
    .bind("akquant")
    .execute(db)
    .await;
    if let Err(err) = insert {
        fail_task(
            db,
            task_id,
            user_id,
            &AppError::Internal(format!("report insert: {err}")),
        )
        .await;
        return;
    }

    // 9. Success + the notification.
    //
    // ★ lock_hash **在这里也写一遍**：发起方在主回测阶段就写了它，
    //   但**搭车者 / 复用者**只拿到结果 —— 他们的行也要有同一个指纹
    //   （§8.2：证据链要能回答「这个结果是怎么来的」）。
    let _ = sqlx::query("UPDATE backtest_tasks SET lock_hash = $2 WHERE id = $1")
        .bind(task_id)
        .bind(&done.lock_hash)
        .execute(db)
        .await;

    let _ = sqlx::query(
        "UPDATE backtest_tasks
         SET status = 'success', progress = 100, finished_at = $2, error = NULL
         WHERE id = $1 AND status <> 'cancelled'",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(db)
    .await;

    let _ = crate::services::messages::insert_notification(
        db,
        user_id,
        crate::models::messages::MessageCategory::BacktestDone,
        &format!("回测已完成：策略 {}", done.strategy_name),
        Some(&format!(
            "总收益 {:.2}% · 最大回撤 {:.2}% · 成交 {} 笔",
            done.report.metrics.total_return * 100.0,
            done.report.metrics.max_drawdown * 100.0,
            done.report.metrics.trade_count
        )),
        Some(&format!("/backtest/{task_id}")),
    )
    .await;
}

/// 落一个**共享**结果 —— 搭车者与复用者都要用它。
pub async fn apply_outcome(db: &PgPool, task_id: Uuid, user_id: Uuid, outcome: Outcome) {
    match outcome {
        Outcome::Done(done) => persist_done(db, task_id, user_id, &done).await,
        Outcome::Failed { code, message } => {
            fail_task_raw(db, task_id, user_id, &code, &message).await
        }
        Outcome::Cancelled => mark_cancelled(db, task_id).await,
    }
}

/// 搭车 —— 订阅别人的计算，等它出结果（方案 §8.6 第 2 条）。
///
/// ★ 进度**跟着走**（新订阅者先回放已产生的进度）：槽位的每次进度
///   更新都镜像到**自己的**任务行。
/// ★ 结果**各写各的**：报告落在自己的 task_id 下（user_id 各自）。
pub async fn ride(db: PgPool, user_id: Uuid, task_id: Uuid, mut rx: watch::Receiver<SlotState>) {
    loop {
        let state = rx.borrow().clone();
        if state.progress > 0 {
            set_progress(&db, task_id, state.progress as i32).await;
        }
        if let Some(outcome) = state.outcome {
            apply_outcome(&db, task_id, user_id, outcome).await;
            return;
        }
        if rx.changed().await.is_err() {
            // 发布者没了还没出结果 —— 那一侧出事了（不能当成成功）。
            fail_task_raw(
                &db,
                task_id,
                user_id,
                "internal",
                "共享计算没有产出结果（发起方中途失败）",
            )
            .await;
            return;
        }
    }
}

/// 把任务标成「已取消」（方案 §8.6 第 1 条）。
async fn mark_cancelled(db: &PgPool, task_id: Uuid) {
    let _ = sqlx::query(
        "UPDATE backtest_tasks
         SET status = 'cancelled', finished_at = $2,
             cancel_requested = true,
             error_code = $3,
             error = $4
         WHERE id = $1 AND status IN ('queued', 'running')",
    )
    .bind(task_id)
    .bind(Utc::now())
    // ★ 被取消**不是**「失败」—— 前端要分开显示（§9.3 的 `task.cancelled`）。
    .bind(AppError::BacktestCancelled.code())
    .bind("回测已被取消")
    .execute(db)
    .await;
}

/// The semantics version — 换撮合实现或换任一侧 Polars 必须换它（§8.2）。
pub const SEMANTICS_VERSION: &str = "sp.cn.daily.v1+polars0.49.1-rust+polars1.x-python";

/// The limitations of a run — 写进证据链，不藏着。
fn limitations(
    req: &CreateBacktestRequest,
    ctx: &data::DataCtx,
    lookahead: &audit::LookaheadAudit,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // ★ 静态止损 / 止盈**现在进撮合了**（本轮实测了成交价口径）：
    //   止损 = 触发卖单（跳空 → 开盘价，盘中触及 → 触发价），
    //   止盈 = 限价卖单。所以上一轮那条
    //   「static_stop_loss_not_enforced」**撤销**。
    if parse_f64(&req.trailing_stop_pct).unwrap_or(0.0) > 0.0 {
        // ★ 移动止损的价差是**上一根 bar 的峰值**算出来的（胶水在每根
        //   bar 结束时重算并重挂），所以 bar 内的触发价用的是「上一根
        //   的峰值」而不是「本根的最高价」。引擎的参考位是逐 bar 更新的，
        //   但**价差**不是 —— 这是引擎能力的边界，如实写明。
        out.push("trailing_stop_offset_lags_one_bar".to_string());
    }
    if ctx.no_reference_price_days > 0 {
        out.push(format!(
            "no_reference_price_days:{}",
            ctx.no_reference_price_days
        ));
    }
    // 日线表里没有指数行 → 本期**不产出**超额收益（§8.5）。
    out.push("benchmark_unavailable".to_string());
    // 费用不随时间变化（AKQuant 的费用参数没有生效日期概念，§8.3.2）。
    out.push("fee_preset_applied_at_run_end".to_string());
    // ★ 期末**不产生平仓成交**（§8.3.1）：`exit_on_last_bar=True` 实测
    //   不生成平仓单，净值里含的是**盯市市值**。两个口径不能混 ——
    //   这里选的是「盯市」，所以要写明（§8.3.1 的处置列）。
    out.push("terminal_settlement_is_mark_to_market".to_string());
    // ★ 前视审计没通过 —— 结果标 suspected_lookahead（§8.7）。
    //   审计**失败**（没跑完）也算：拿不到审计结论不等于通过了审计。
    if !lookahead.passed {
        out.push("suspected_lookahead".to_string());
    }
    // ★ **价格口径**要说清楚（§8.3.2）：信号侧用什么价系、成交侧永远
    //   是原始价。口径变了，结果就不可比 —— 前端据此常驻显示。
    out.push(format!("signal_prices_are_{}", ctx.price_basis.as_str()));
    out.push("execution_prices_are_raw".to_string());
    // ★ **复权链的覆盖**：没有除权事件的标的，它的「复权价」等于原始价
    //   —— 这不是错，但要**说出来**（否则用户以为整段都是连续价系）。
    if ctx.adj_empty_codes > 0 {
        out.push(format!(
            "adj_factor_chain_absent_for:{}",
            ctx.adj_empty_codes
        ));
    }
    if ctx.price_basis == PriceBasis::Qfq {
        out.push(format!("price_anchor_date:{}", ctx.price_anchor_date));
    }
    out
}

/// Persist a progress step.
async fn set_progress(db: &PgPool, task_id: Uuid, progress: i32) {
    let _ = sqlx::query("UPDATE backtest_tasks SET progress = $1 WHERE id = $2")
        .bind(progress)
        .bind(task_id)
        .execute(db)
        .await;
}

/// Mark the task failed and notify the owner.
async fn fail_task(db: &PgPool, task_id: Uuid, user_id: Uuid, err: &AppError) {
    fail_task_raw(db, task_id, user_id, err.code(), &err.to_string()).await;
}

/// Mark the task failed with an explicit code + message.
///
/// ★ 状态更新带 AND status <> 'cancelled'：**取消先到的那一边赢** ——
///   一个被取消的任务不能又变成「失败」。
pub async fn fail_task_raw(db: &PgPool, task_id: Uuid, user_id: Uuid, code: &str, message: &str) {
    let _ = sqlx::query(
        "UPDATE backtest_tasks
         SET status = 'failed', error = $2, error_code = $3, finished_at = $4
         WHERE id = $1 AND status <> 'cancelled'",
    )
    .bind(task_id)
    .bind(message)
    .bind(code)
    .bind(Utc::now())
    .execute(db)
    .await;
    let _ = crate::services::messages::insert_notification(
        db,
        user_id,
        crate::models::messages::MessageCategory::BacktestDone,
        "回测失败",
        Some(message),
        Some(&format!("/backtest/{task_id}")),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::models::backtest::{BacktestCost, CreateBacktestRequest};
    use chrono::NaiveDate;

    fn request() -> CreateBacktestRequest {
        CreateBacktestRequest {
            strategy_id: None,
            strategy_ref: None,
            params: serde_json::json!({}),
            universe: vec![],
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.10".into(),
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            trailing_stop_pct: "0.05".into(),
            max_hold_days: 12,
            max_holdings: 20,
            price_basis: "qfq".into(),
            price_anchor_date: None,
            force: false,
        }
    }

    #[test]
    fn the_price_basis_defaults_to_qfq_and_the_anchor_to_the_window_end() {
        // ★ 默认**前复权**（§8.3.2）：除权日的价格跳空是假的，不复权的
        //   信号会把那一下当成真的崩盘。
        let req = request();
        assert_eq!(effective_price_basis(&req), PriceBasis::Qfq);
        assert_eq!(effective_price_anchor(&req), req.end_date);
    }

    #[test]
    fn an_explicit_basis_and_anchor_win() {
        let mut req = request();
        req.price_basis = "raw".into();
        req.price_anchor_date = Some(chrono::NaiveDate::from_ymd_opt(2024, 3, 1).unwrap());
        assert_eq!(effective_price_basis(&req), PriceBasis::Raw);
        assert_eq!(
            effective_price_anchor(&req),
            chrono::NaiveDate::from_ymd_opt(2024, 3, 1).unwrap()
        );
    }

    #[test]
    fn the_risk_config_reaches_the_engine_spec() {
        let spec = build_spec(&request());
        assert_eq!(spec.stop_loss_pct, 0.08);
        assert_eq!(spec.take_profit_pct, 0.30);
        assert_eq!(spec.trailing_stop_pct, 0.05);
        assert_eq!(spec.max_hold_days, 12);
    }

    #[test]
    fn the_risk_config_is_part_of_the_fingerprint() {
        // ★ 风控参数必须进 lock_hash —— 改了止损比例就是**另一次运行**，
        //   旧结果不可直接复用（方案 §8.2）。
        let base = crate::services::backtest::spec::RunSpec::new(
            "sp.cn.daily.v1",
            crate::services::backtest::spec::StrategySnapshot::of(
                "s",
                "sha",
                crate::services::strategy::types::ExecutionBackend::PolarsExpr,
                &Params::new(),
                None,
                "sig-sha",
            ),
            crate::services::backtest::spec::DataLock {
                revision: BTreeMap::new(),
                bars_rows: 0,
                metrics_rows: 0,
                adj_rows: 0,
                adj_events_dropped: 0,
                price_anchor_date: Some(NaiveDate::from_ymd_opt(2024, 6, 1).unwrap()),
                price_basis: crate::services::backtest::spec::PriceBasis::Raw,
                universe: vec![],
                start: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                end: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            },
            build_spec(&request()),
        );
        let mut other = base.clone();
        other.config.stop_loss_pct = 0.09;
        assert_ne!(base.lock_hash(), other.lock_hash());
    }

    #[test]
    fn an_unparsable_risk_parameter_turns_the_risk_off() {
        // 解析不了就当「没配」—— 请求已经在 create_task 里校验过，
        // 这里的兜底只是不让 worker 崩。
        let mut req = request();
        req.stop_loss_pct = "not-a-number".into();
        assert_eq!(build_spec(&req).stop_loss_pct, 0.0);
    }
}
