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

use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::RwLock;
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
pub const MAX_PANEL_CELLS: usize = 2_000_000;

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
        return Ok(codes);
    }

    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT code FROM watchlist WHERE user_id = $1 ORDER BY code")
            .bind(user_id)
            .fetch_all(db)
            .await
            .map_err(|e| AppError::Internal(format!("load watchlist: {e}")))?;
    Ok(rows.into_iter().map(|(code,)| code).collect())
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
        let (panel, entry, exit) = crate::services::strategy::engine::evaluate_python_masks(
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
            engine_run::run(self.engine, &bars, &matrix.signals, self.spec, &self.boards).await?;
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

/// The background worker — drives one task from queued to success/failed.
pub async fn run_worker(
    db: PgPool,
    deps: RunDeps,
    user_id: Uuid,
    task_id: Uuid,
    req: CreateBacktestRequest,
) {
    // 1. Flip to running.
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'running', started_at = $2, progress = 0
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(&db)
    .await;

    // 2. Resolve the strategy.
    let resolved = match resolve(&db, &deps, user_id, &req).await {
        Ok(resolved) => resolved,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, PROGRESS_RESOLVED).await;

    // 3. The universe.
    let universe = match resolve_universe(&db, user_id, &req).await {
        Ok(universe) => universe,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };

    // 4. The real market data.
    let ctx = match data::load(
        &db,
        &universe,
        req.start_date,
        req.end_date,
        &resolved.def.asset_types,
        effective_price_basis(&req),
        effective_price_anchor(&req),
    )
    .await
    {
        Ok(ctx) => ctx,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, PROGRESS_DATA).await;

    // 5. The strategy masks — the Python sidecar evaluates the carrier.
    //    The signals are resolved **first** (方案 §7.1): a strategy that
    //    references a signal nobody can see must fail loudly, not run
    //    without it.
    let signals = match crate::services::strategy::signal::resolve_for(&db, &resolved.def).await {
        Ok(signals) => signals,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let (panel, entry, exit) = match crate::services::strategy::engine::evaluate_python_masks(
        deps.runtime.as_ref(),
        &ctx.market,
        &resolved.def,
        &resolved.params,
        &signals,
    )
    .await
    {
        Ok(masks) => masks,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, PROGRESS_MASK).await;

    // 6. The candidate sets — the Rust scoring kernel.
    let matrix = match candidates::build(
        &panel,
        &entry,
        exit.as_ref(),
        &resolved.def.scoring,
        &resolved.def.scoring_directions,
        req.max_holdings as usize,
    ) {
        Ok(matrix) => matrix,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, PROGRESS_CANDIDATES).await;

    // 7. The engine.
    let mut engine_spec = build_spec(&req);
    // ★ `max_hold_days = 0` = 用策略自己声明的 `MAX_HOLD_DAYS`（§7.0 的
    //   契约常量）；请求里给了就以请求为准（用户的显式选择）。
    if engine_spec.max_hold_days == 0 {
        engine_spec.max_hold_days = resolved.def.max_hold_days.unwrap_or(0).max(0);
    }
    let run = match engine_run::run(
        deps.engine.as_ref(),
        &ctx.bars,
        &matrix.signals,
        &engine_spec,
        &ctx.boards,
    )
    .await
    {
        Ok(run) => run,
        Err(err) => {
            fail_task(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, PROGRESS_ENGINE).await;

    // 7.5 The factor attribution + the per-symbol breakdown (方案 §3.8 /
    //     §11.3 的「因子归因」与「分标的」).
    //
    // ★ 归因的因子值来自**面板**（Rust 侧物化好的列）—— 策略不得重算
    //   因子（§7.2 第五条）。这里只是把胜/亏两笔单在**入场信号日**的
    //   因子取值取出来求均值（零额外计算）。
    // ★ 配对用 `metrics::round_trips` —— 与报告里的胜率**同一份**口径，
    //   否则「归因的盈利单占比」与「指标卡的胜率」会对不上。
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

    // 8. The run spec —— the fingerprint of the run (§8.2).
    //
    // ★ lock_hash 必须覆盖「跑的是哪份代码」与「跑的是哪份数据」：
    //   .py 是可执行代码，数据会换代 —— 少覆盖一项，就有一类
    //   「结果变了但说不清为什么」的场景（§8.2 / §14）。
    let run_spec =
        match build_run_spec(&db, &req, &resolved, &universe, &engine_spec, &signals).await {
            Ok(run_spec) => run_spec,
            Err(err) => {
                fail_task(&db, task_id, user_id, &err).await;
                return;
            }
        };
    let lock_hash = run_spec.lock_hash();
    let _ = sqlx::query("UPDATE backtest_tasks SET lock_hash = $2 WHERE id = $1")
        .bind(task_id)
        .bind(&lock_hash)
        .execute(&db)
        .await;

    // 9. The lookahead audit (§8.7).
    //
    // ★ **审计不计入超时预算**（§8.6 第 4 条），而且**审计失败只打标**
    //   （suspected_lookahead），**不推翻主结果** —— 一条前视警报不该
    //   把用户已经拿到的回测抹掉。
    set_progress(&db, task_id, PROGRESS_AUDIT).await;
    let lookahead = if deps.lookahead_audit {
        let runner = ChainRunner {
            runtime: deps.runtime.as_ref(),
            engine: deps.engine.as_ref(),
            def: &resolved.def,
            params: &resolved.params,
            spec: &engine_spec,
            signals: &signals,
            boards: &ctx.boards,
        };
        match audit::run(&runner, &ctx.market, &ctx.bars, &report).await {
            Ok(audit) => audit,
            Err(err) => audit::LookaheadAudit::failed(&format!("前视审计未能完成: {err}")),
        }
    } else {
        // ★ 关掉了就说关掉了 —— 一条**没跑**的审计不能被当成「审计通过」。
        audit::LookaheadAudit::skipped("前视审计已被配置项 BACKTEST_LOOKAHEAD_AUDIT 关闭")
    };

    // 10. Persist the report.
    let report_dto = crate::models::backtest::BacktestReportDto::from_report(&report);
    let metrics = serde_json::to_value(&report_dto.metrics).unwrap_or_else(|_| json!({}));
    let equity_curve = serde_json::to_value(&report_dto.equity_curve).unwrap_or_else(|_| json!([]));
    let trades = serde_json::to_value(&report_dto.trades).unwrap_or_else(|_| json!([]));
    let holdings = report_dto.holdings_summary.clone();
    let heatmap = report_dto.heatmap.clone();
    let attribution_json =
        serde_json::to_value(&report_dto.attribution).unwrap_or_else(|_| json!(null));

    let evidence = json!({
        "engine_version": run.engine_version,
        "engine_metrics": run.engine_metrics,
        "metric_mismatches": run.mismatches,
        "metrics_skipped": run.skipped,
        "cross_check": engine_run::cross_check_summary(&run),
        "semantics_version": SEMANTICS_VERSION,
        "symbols": data::symbols_of(&ctx),
        "dates": ctx.dates.len(),
        "entries": matrix.entries,
        "exits": matrix.exits,
        "no_reference_price_days": ctx.no_reference_price_days,
        "strategy_code_sha256": resolved.def.code_sha256,
        "lock_hash": lock_hash,
        // ★ The lookahead audit (§8.7) —— 前端据此渲染红条。
        "lookahead_audit": lookahead,
        "limitations": limitations(&req, &ctx, &lookahead),
    });
    // ★ spec_json **就是** RunSpec（§8.2）：不多不少 —— 少一个字段就是
    //   少一类「这个结果是怎么来的」的答案；多一个「有字段但没生效」
    //   的字段更坏（§18.16.9）。
    let mut spec_json = run_spec.canonical();
    if let serde_json::Value::Object(map) = &mut spec_json {
        map.insert("lock_hash".to_string(), json!(lock_hash));
        map.insert("strategy_ref".to_string(), json!(resolved.reference));
    }

    let insert = sqlx::query(
        "INSERT INTO backtest_reports
         (task_id, metrics, equity_curve, holdings_summary, trades, heatmap,
          attribution, spec_json, evidence_json, semantics_version, engine_id)
         VALUES ($1, $2::jsonb, $3::jsonb, $4::jsonb, $5::jsonb, $6::jsonb,
                 $7::jsonb, $8::jsonb, $9::jsonb, $10, $11)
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
    .bind(&spec_json)
    .bind(&evidence)
    .bind(SEMANTICS_VERSION)
    .bind("akquant")
    .execute(&db)
    .await;
    if let Err(err) = insert {
        fail_task(
            &db,
            task_id,
            user_id,
            &AppError::Internal(format!("report insert: {err}")),
        )
        .await;
        return;
    }

    // 9. Success + the notification.
    let _ = sqlx::query(
        "UPDATE backtest_tasks
         SET status = 'success', progress = 100, finished_at = $2, error = NULL
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(&db)
    .await;

    let _ = crate::services::messages::insert_notification(
        &db,
        user_id,
        crate::models::messages::MessageCategory::BacktestDone,
        &format!("回测已完成：策略 {}", resolved.def.name),
        Some(&format!(
            "总收益 {:.2}% · 最大回撤 {:.2}% · 成交 {} 笔",
            report.metrics.total_return * 100.0,
            report.metrics.max_drawdown * 100.0,
            report.metrics.trade_count
        )),
        Some(&format!("/backtest/{task_id}")),
    )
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
    let message = err.to_string();
    let code = err.code().to_string();
    let _ = sqlx::query(
        "UPDATE backtest_tasks
         SET status = 'failed', error = $2, error_code = $3, finished_at = $4
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(&message)
    .bind(&code)
    .bind(Utc::now())
    .execute(db)
    .await;
    let _ = crate::services::messages::insert_notification(
        db,
        user_id,
        crate::models::messages::MessageCategory::BacktestDone,
        "回测失败",
        Some(&message),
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
