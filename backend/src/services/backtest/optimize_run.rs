//! 参数优化与样本外验证的**编排** —— 方案 §8.10（M7）。
//!
//! ★ **内核是纯函数**（分折、稳健分、高原判据、收敛度、漂移）在
//!   optimize.rs —— 那里零 async、零 IO，能单测钉死。
//!   本模块只做**编排**：真跑 N 次回测、把结果拼成 DTO。
//!
//! ★ **优化时不开前视审计**（§8.7 明说：优化 / 试算不开审计）：
//!   一次网格搜索要跑几十遍，每遍都重跑整条审计链会把成本翻几倍；
//!   而且审计的结论对「同一段数据上的不同参数」没有增量信息。
//!   **但**不许静默跳过 —— 结果的 limitations 里会写明「审计未开启」。
//!
//! ★ **验证窗是「打分窗」，不是「另跑一遍回测」**：整条净值曲线只跑
//!   一次，每个验证窗从曲线上切一段算分。理由见 optimize::score_window。

use std::collections::BTreeMap;

use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::backtest::{
    CombinationDto, OptimizePreview, OptimizeRequest, OptimizeResult, WalkForwardFoldDto,
    WalkForwardRequest, WalkForwardResult, WindowDto,
};
use crate::services::backtest::candidates;
use crate::services::backtest::data;
use crate::services::backtest::engine::EngineSpec;
use crate::services::backtest::engine_run;
use crate::services::backtest::optimize::{self, CombinationScore, Fold, WalkForwardFold};
use crate::services::backtest::task::{self, RunDeps};
use crate::services::backtest::types::BacktestReport;
use crate::services::strategy::types::StrategyDefinition;

/// The maximum number of backtest runs one optimization job may take.
///
/// ★ 网格上限 2000（§8.10）管的是**组合数**；真正花钱的是**回测次数**
///   （组合数 × 折数），那才是会拖垮机器的那个量。这里给它一个更紧的
///   闸 —— 超了**直接报错**并说清楚要缩小什么，**不许**静默截断
///   （截断会让「搜了什么」变得不可知）。
pub const MAX_TOTAL_RUNS: usize = 200;

// ============================================================================
// The plan —— 建任务时就要算出来（运行前给验证窗预览，§8.10）。
// ============================================================================

/// The validated plan of a parameter optimization.
#[derive(Debug, Clone)]
pub struct OptimizePlan {
    pub objective: String,
    pub k_folds: usize,
    pub grid: BTreeMap<String, Vec<Value>>,
    pub combinations: Vec<BTreeMap<String, Value>>,
    /// The validation windows —— 互不重叠等分（§8.10）。
    pub windows: Vec<Fold>,
    /// The number of backtest runs (组合数 —— 每个组合跑一次)。
    pub total_runs: usize,
}

/// The validated plan of a walk-forward run.
#[derive(Debug, Clone)]
pub struct WalkForwardPlan {
    pub objective: String,
    pub grid: BTreeMap<String, Vec<Value>>,
    pub combinations: Vec<BTreeMap<String, Value>>,
    pub folds: Vec<WalkForwardFold>,
    /// The number of backtest runs (组合数 × 折数)。
    pub total_runs: usize,
}

/// Validate an optimization request and lay out its plan.
///
/// ★ **在建任务之前就要跑一遍** —— 用户要的是 400 + 一句人话，不是
///   「任务跑起来才失败」。
pub fn plan_optimize(req: &OptimizeRequest) -> AppResult<OptimizePlan> {
    // ① The objective —— 白名单 + 退化目标 + 算不出来的。
    if let Some(reason) = optimize::objective_refusal(&req.objective) {
        return Err(AppError::ValidationStrategyConfig(reason));
    }
    // ② The grid —— 上限 2000（§8.10）。
    let combinations = optimize::grid_combinations(&req.grid)?;
    if combinations.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    // ③ The folds —— 2..6，默认 4。
    let k_folds = req.k_folds.unwrap_or(optimize::DEFAULT_K_FOLDS);
    if !(optimize::MIN_K_FOLDS..=optimize::MAX_K_FOLDS).contains(&k_folds) {
        return Err(AppError::ValidationOutOfRange);
    }
    // ④ The windows —— 互不重叠等分。
    let windows = optimize::split_folds(req.base.start_date, req.base.end_date, k_folds);
    if windows.is_empty() {
        return Err(AppError::ValidationOutOfRange);
    }
    let total_runs = combinations.len();
    if total_runs > MAX_TOTAL_RUNS {
        return Err(AppError::ValidationTooLarge(format!(
            "参数网格有 {total_runs} 组 —— 超过单次优化 {MAX_TOTAL_RUNS} 次回测的上限 —— 请缩小网格"
        )));
    }
    Ok(OptimizePlan {
        objective: req.objective.clone(),
        k_folds,
        grid: req.grid.clone(),
        combinations,
        windows,
        total_runs,
    })
}

/// Validate a walk-forward request and lay out its plan.
pub fn plan_walk_forward(req: &WalkForwardRequest) -> AppResult<WalkForwardPlan> {
    if let Some(reason) = optimize::objective_refusal(&req.objective) {
        return Err(AppError::ValidationStrategyConfig(reason));
    }
    let combinations = optimize::grid_combinations(&req.grid)?;
    if combinations.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    let train_days = req.train_days.unwrap_or(optimize::DEFAULT_TRAIN_DAYS);
    let test_days = req.test_days.unwrap_or(optimize::DEFAULT_TEST_DAYS);
    let step_days = req.step_days.unwrap_or(optimize::DEFAULT_STEP_DAYS);
    // ★ 区间不足 → **直接失败**（§8.10），不静默降折。
    let folds = optimize::walk_forward_folds(
        req.base.start_date,
        req.base.end_date,
        train_days,
        test_days,
        step_days,
    )?;
    let total_runs = combinations.len() * folds.len();
    if total_runs > MAX_TOTAL_RUNS {
        return Err(AppError::ValidationTooLarge(format!(
            "参数网格有 {} 组、滚动 {} 折 —— 合计 {total_runs} 次回测，超过上限 {MAX_TOTAL_RUNS} —— 请缩小网格或缩短区间",
            combinations.len(),
            folds.len()
        )));
    }
    Ok(WalkForwardPlan {
        objective: req.objective.clone(),
        grid: req.grid.clone(),
        combinations,
        folds,
        total_runs,
    })
}

/// The preview of an optimization plan —— 建任务时同步返回（§8.10）。
pub fn preview_of(plan: &OptimizePlan) -> OptimizePreview {
    OptimizePreview {
        objective: plan.objective.clone(),
        k_folds: plan.k_folds,
        windows: plan
            .windows
            .iter()
            .map(|fold| WindowDto {
                index: fold.index,
                start: fold.start,
                end: fold.end,
            })
            .collect(),
        grid_size: plan.combinations.len(),
        total_runs: plan.total_runs,
    }
}

/// The preview of a walk-forward plan.
pub fn walk_forward_preview_of(plan: &WalkForwardPlan) -> OptimizePreview {
    OptimizePreview {
        objective: plan.objective.clone(),
        k_folds: plan.folds.len(),
        windows: plan
            .folds
            .iter()
            .map(|fold| WindowDto {
                index: fold.index,
                start: fold.test_start,
                end: fold.test_end,
            })
            .collect(),
        grid_size: plan.combinations.len(),
        total_runs: plan.total_runs,
    }
}

// ============================================================================
// One run —— 「跑一次回测」的那条链。
// ============================================================================

/// Run one backtest over one prepared context —— 复用回测的**同一条链**
/// （面板 → 掩码 → 候选 → 撮合 → Rust 侧指标）。
///
/// ★ **候选集合来自策略**（candidates::build）、**指标以 Rust 侧为准**
///   （engine_run::from_outcome）—— 优化跑的是**同一个引擎**，不是另一套
///   「近似实现」。
async fn run_one(
    deps: &RunDeps,
    def: &StrategyDefinition,
    params: &crate::services::strategy::types::Params,
    ctx: &data::DataCtx,
    engine_spec: &EngineSpec,
    top_n: usize,
    signals: &crate::services::strategy::signal::SignalSet,
) -> AppResult<BacktestReport> {
    let (panel, entry, exit, _fired) = crate::services::strategy::engine::evaluate_python_masks(
        deps.runtime.as_ref(),
        &ctx.market,
        def,
        params,
        signals,
    )
    .await?;
    let matrix = candidates::build(
        &panel,
        &entry,
        exit.as_ref(),
        &def.scoring,
        &def.scoring_directions,
        top_n,
    )?;
    let run = engine_run::run(
        deps.engine.as_ref(),
        &ctx.bars,
        &matrix.signals,
        engine_spec,
        &ctx.boards,
    )
    .await?;
    Ok(run.report)
}

// ============================================================================
// The optimize worker.
// ============================================================================

/// The background worker of a parameter optimization —— 方案 §8.10。
pub async fn optimize_worker(
    db: PgPool,
    deps: RunDeps,
    user_id: Uuid,
    task_id: Uuid,
    req: OptimizeRequest,
) {
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'running', started_at = $2, progress = 0
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(&db)
    .await;

    let plan = match plan_optimize(&req) {
        Ok(plan) => plan,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };

    let resolved = match task::resolve(&db, &deps, user_id, &req.base).await {
        Ok(resolved) => resolved,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let universe = match task::resolve_universe(&db, user_id, &req.base, &deps.limits).await {
        Ok(universe) => universe,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let ctx = match data::load(
        &db,
        &universe,
        req.base.start_date,
        req.base.end_date,
        &data::LoadSpec {
            asset_types: &resolved.def.asset_types,
            price_basis: task::effective_price_basis(&req.base),
            price_anchor_date: task::effective_price_anchor(&req.base),
            limits: &deps.limits,
        },
    )
    .await
    {
        Ok(ctx) => ctx,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    set_progress(&db, task_id, 15).await;

    let mut engine_spec = task::build_spec(&req.base);
    if engine_spec.max_hold_days == 0 {
        engine_spec.max_hold_days = resolved.def.max_hold_days.unwrap_or(0).max(0);
    }
    let top_n = req.base.max_holdings as usize;

    // ── The grid ──
    // The signals are resolved **once** —— the grid runs the same strategy,
    // so the same signal set applies to every combination (方案 §7.1).
    let signals = match crate::services::strategy::signal::resolve_for(&db, &resolved.def).await {
        Ok(signals) => signals,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };

    let mut combinations: Vec<CombinationScore> = Vec::with_capacity(plan.combinations.len());
    for (index, combo) in plan.combinations.iter().enumerate() {
        let params = task::effective_params(&resolved.def, &req.base.params, combo);
        let report = match run_one(
            &deps,
            &resolved.def,
            &params,
            &ctx,
            &engine_spec,
            top_n,
            &signals,
        )
        .await
        {
            Ok(report) => report,
            Err(err) => {
                fail(&db, task_id, user_id, &err).await;
                return;
            }
        };
        let mut windows = Vec::with_capacity(plan.windows.len());
        for fold in &plan.windows {
            match optimize::score_window(&report, fold.start, fold.end, &plan.objective) {
                Ok(score) => windows.push(score),
                Err(err) => {
                    fail(&db, task_id, user_id, &err).await;
                    return;
                }
            }
        }
        combinations.push(optimize::summarize(combo.clone(), windows));
        let progress = 15 + ((index + 1) * 80 / plan.combinations.len().max(1)) as i32;
        set_progress(&db, task_id, progress.min(95)).await;
    }

    // ── Assemble ──
    optimize::rank(&mut combinations);
    let champion = optimize::champion(&combinations).cloned();
    let plateau = champion
        .as_ref()
        .map(|c| optimize::plateau_of(&c.params, &plan.grid, &combinations))
        .unwrap_or("unknown");

    // The convergence —— 每个验证窗各自的冠军是否一致。
    let mut winners: Vec<String> = Vec::with_capacity(plan.windows.len());
    for window_index in 0..plan.windows.len() {
        let best = combinations.iter().max_by(|a, b| {
            let left = a
                .windows
                .get(window_index)
                .map(|w| w.value)
                .unwrap_or(f64::NEG_INFINITY);
            let right = b
                .windows
                .get(window_index)
                .map(|w| w.value)
                .unwrap_or(f64::NEG_INFINITY);
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(best) = best {
            winners.push(best.signature.clone());
        }
    }
    let convergence = optimize::convergence_kind(&winners);

    // The degradation —— 冠军相对「每窗各自取最优」的差距。
    let oracle_mean = oracle_mean(&combinations, plan.windows.len());
    let champion_mean = champion
        .as_ref()
        .map(|c| {
            let values: Vec<f64> = c.windows.iter().map(|w| w.value).collect();
            optimize::median(&values)
        })
        .unwrap_or(0.0);
    let degradation = optimize::degradation(oracle_mean, champion_mean);

    let insufficient_trades = combinations
        .iter()
        .filter(|c| c.insufficient_trades)
        .count();

    let result = OptimizeResult {
        task_id,
        objective: plan.objective.clone(),
        k_folds: plan.k_folds,
        windows: plan
            .windows
            .iter()
            .map(|fold| WindowDto {
                index: fold.index,
                start: fold.start,
                end: fold.end,
            })
            .collect(),
        champion: champion.as_ref().map(to_dto),
        combinations: combinations.iter().map(to_dto).collect(),
        plateau: plateau.to_string(),
        convergence: convergence.to_string(),
        degradation,
        total_runs: plan.total_runs,
        insufficient_trades,
        limitations: optimize_limitations(&plan.objective, champion.as_ref()),
        expires_at: Utc::now()
            + chrono::Duration::from_std(deps.optimize_store.ttl()).unwrap_or_default(),
    };
    let payload = crate::models::backtest::OptimizationPayload::Optimize(result);
    let expires_at = deps.optimize_store.put(task_id, payload).await;

    // ── Success ──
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
        &format!("参数优化完成：{}", plan.objective),
        Some(&format!(
            "冠军稳健分 {:.4} · {} 组参数 · 结果 {} 后过期（可导出 CSV）",
            champion.as_ref().map(|c| c.robust_score).unwrap_or(0.0),
            combinations.len(),
            expires_at.format("%H:%M:%S")
        )),
        Some(&format!("/optimize/{task_id}")),
    )
    .await;
}

/// The mean of the per-window best values —— 「每窗各自取最优」的天花板。
fn oracle_mean(combinations: &[CombinationScore], windows: usize) -> f64 {
    if combinations.is_empty() || windows == 0 {
        return 0.0;
    }
    let mut sum = 0.0;
    for window_index in 0..windows {
        let best = combinations
            .iter()
            .filter_map(|c| c.windows.get(window_index).map(|w| w.value))
            .fold(f64::NEG_INFINITY, f64::max);
        if best.is_finite() {
            sum += best;
        }
    }
    sum / windows as f64
}

/// Project a scored combination into its wire DTO.
fn to_dto(combination: &CombinationScore) -> CombinationDto {
    CombinationDto {
        params: combination.params.clone(),
        signature: combination.signature.clone(),
        robust_score: combination.robust_score,
        median: combination.median,
        worst: combination.worst,
        total_trades: combination.total_trades,
        insufficient_trades: combination.insufficient_trades,
        window_values: combination.windows.iter().map(|w| w.value).collect(),
        window_returns: combination.windows.iter().map(|w| w.total_return).collect(),
    }
}

/// The limitations of an optimization —— 写清楚，不藏着。
fn optimize_limitations(objective: &str, champion: Option<&CombinationScore>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // ★ 优化 / 试算**不开前视审计**（§8.7）—— 不许静默跳过。
    out.push("lookahead_audit_not_run_for_optimization".to_string());
    // 验证窗是**打分窗**：仓位跨窗延续，窗与窗不是完全独立的持仓。
    out.push("validation_windows_score_one_continuous_path".to_string());
    // 结果**只存内存** 5 分钟 —— 过期就没了，导出 CSV 才是存档。
    out.push("result_is_memory_only_ttl_5min".to_string());
    if objective == "excess_return" {
        // 日线表里没有指数行 → 基准收益恒为 0 → 超额收益 = 总收益。
        out.push("excess_return_equals_total_return_without_benchmark".to_string());
    }
    if let Some(champion) = champion {
        if champion.insufficient_trades {
            out.push(format!(
                "champion_below_min_trades_total:{}<{}",
                champion.total_trades,
                optimize::MIN_TRADES_TOTAL
            ));
        }
    }
    out
}

// ============================================================================
// The walk-forward worker.
// ============================================================================

/// The best combination of one walk-forward fold —— 训练窗选出的那一组。
struct FoldPick {
    params: BTreeMap<String, Value>,
    /// The objective's value inside the training window (in-sample).
    is_value: f64,
    /// The objective's value inside the test window (out-of-sample).
    oos_value: f64,
    /// The test window's total return.
    oos_return: f64,
    /// The closed trades inside the test window.
    oos_trades: u32,
}

/// The background worker of a walk-forward run —— 方案 §8.10。
pub async fn walk_forward_worker(
    db: PgPool,
    deps: RunDeps,
    user_id: Uuid,
    task_id: Uuid,
    req: WalkForwardRequest,
) {
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'running', started_at = $2, progress = 0
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(Utc::now())
    .execute(&db)
    .await;

    let plan = match plan_walk_forward(&req) {
        Ok(plan) => plan,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let resolved = match task::resolve(&db, &deps, user_id, &req.base).await {
        Ok(resolved) => resolved,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let universe = match task::resolve_universe(&db, user_id, &req.base, &deps.limits).await {
        Ok(universe) => universe,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };
    let mut engine_spec = task::build_spec(&req.base);
    if engine_spec.max_hold_days == 0 {
        engine_spec.max_hold_days = resolved.def.max_hold_days.unwrap_or(0).max(0);
    }
    let top_n = req.base.max_holdings as usize;

    // The signals are resolved **once** —— every fold runs the same
    // strategy, so the same signal set applies (方案 §7.1).
    let signals = match crate::services::strategy::signal::resolve_for(&db, &resolved.def).await {
        Ok(signals) => signals,
        Err(err) => {
            fail(&db, task_id, user_id, &err).await;
            return;
        }
    };

    let mut fold_results: Vec<WalkForwardFoldDto> = Vec::with_capacity(plan.folds.len());
    let mut signatures: Vec<String> = Vec::with_capacity(plan.folds.len());
    let mut included_returns: Vec<f64> = Vec::new();
    let mut included_is: Vec<f64> = Vec::new();
    let mut included_oos: Vec<f64> = Vec::new();
    let mut adopted_params: BTreeMap<String, Value> = BTreeMap::new();

    for (fold_index, fold) in plan.folds.iter().enumerate() {
        // ★ 一折的数据区间 = 训练窗 ∪ 测试窗（两者**相邻**）。训练窗顺带
        //   充当测试窗的**预热**—— 否则 63 天的测试窗前面几十根 bar 的
        //   因子全是空，那样的样本外分数是假的。
        let ctx = match data::load(
            &db,
            &universe,
            fold.train_start,
            fold.test_end,
            &data::LoadSpec {
                asset_types: &resolved.def.asset_types,
                // ★ 锚点用**整次运行**的那个（不是折的末日）—— 换锚点就是
                //   换价系，折与折之间必须可比。
                price_basis: task::effective_price_basis(&req.base),
                price_anchor_date: task::effective_price_anchor(&req.base),
                limits: &deps.limits,
            },
        )
        .await
        {
            Ok(ctx) => ctx,
            Err(err) => {
                fail(&db, task_id, user_id, &err).await;
                return;
            }
        };

        // The grid —— 每一组参数都跑一遍**整段**（训练窗 + 测试窗）。
        let mut best: Option<FoldPick> = None;
        for combo in &plan.combinations {
            let params = task::effective_params(&resolved.def, &req.base.params, combo);
            let report = match run_one(
                &deps,
                &resolved.def,
                &params,
                &ctx,
                &engine_spec,
                top_n,
                &signals,
            )
            .await
            {
                Ok(report) => report,
                Err(err) => {
                    fail(&db, task_id, user_id, &err).await;
                    return;
                }
            };
            let is_score = match optimize::score_window(
                &report,
                fold.train_start,
                fold.train_end,
                &plan.objective,
            ) {
                Ok(score) => score,
                Err(err) => {
                    fail(&db, task_id, user_id, &err).await;
                    return;
                }
            };
            let oos = match optimize::score_window(
                &report,
                fold.test_start,
                fold.test_end,
                &plan.objective,
            ) {
                Ok(score) => score,
                Err(err) => {
                    fail(&db, task_id, user_id, &err).await;
                    return;
                }
            };
            let better = match &best {
                Some(current) => is_score.value > current.is_value,
                None => true,
            };
            if better {
                best = Some(FoldPick {
                    params: combo.clone(),
                    is_value: is_score.value,
                    oos_value: oos.value,
                    oos_return: oos.total_return,
                    oos_trades: oos.trade_count,
                });
            }
        }

        let Some(pick) = best else {
            fail(
                &db,
                task_id,
                user_id,
                &AppError::Internal("walk-forward 的一折没有跑出任何结果".into()),
            )
            .await;
            return;
        };
        let signature = optimize::combination_signature(&pick.params);
        // ★ 交易数不足的折**跳过**，不混入复利（§8.10）。
        let included = pick.oos_trades >= optimize::MIN_OOS_TRADES;
        if included {
            included_returns.push(pick.oos_return);
            included_is.push(pick.is_value);
            included_oos.push(pick.oos_value);
        }
        signatures.push(signature.clone());
        adopted_params = pick.params.clone();

        fold_results.push(WalkForwardFoldDto {
            index: fold.index,
            train_start: fold.train_start,
            train_end: fold.train_end,
            test_start: fold.test_start,
            test_end: fold.test_end,
            best_params: pick.params,
            best_signature: signature,
            is_score: pick.is_value,
            oos_score: pick.oos_value,
            oos_return: pick.oos_return,
            oos_trades: pick.oos_trades,
            included,
        });
        let progress = 10 + ((fold_index + 1) * 85 / plan.folds.len().max(1)) as i32;
        set_progress(&db, task_id, progress.min(95)).await;
    }

    let compounded = optimize::compounded_oos(&included_returns);
    let mean = |values: &[f64]| -> f64 {
        if values.is_empty() {
            0.0
        } else {
            values.iter().sum::<f64>() / values.len() as f64
        }
    };
    let degradation = optimize::degradation(mean(&included_is), mean(&included_oos));
    let drift = optimize::parameter_drift(&signatures);
    let skipped_folds = fold_results.iter().filter(|f| !f.included).count();

    let result = WalkForwardResult {
        task_id,
        objective: plan.objective.clone(),
        folds: fold_results.clone(),
        compounded_oos_return: compounded,
        degradation,
        parameter_drift: drift.to_string(),
        adopted_params,
        included_folds: included_returns.len(),
        skipped_folds,
        limitations: walk_forward_limitations(&plan.objective),
        expires_at: Utc::now()
            + chrono::Duration::from_std(deps.optimize_store.ttl()).unwrap_or_default(),
    };
    let payload = crate::models::backtest::OptimizationPayload::WalkForward(result);
    let expires_at = deps.optimize_store.put(task_id, payload).await;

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
        "滚动样本外验证完成",
        Some(&format!(
            "样本外复利 {:.2}% · {} 折入选 / {} 折跳过 · 参数{}",
            compounded * 100.0,
            included_returns.len(),
            skipped_folds,
            if drift == "stable" {
                "稳定"
            } else {
                "漂移"
            }
        )),
        Some(&format!("/walk-forward/{task_id}")),
    )
    .await;
    let _ = expires_at;
}

/// The limitations of a walk-forward run.
fn walk_forward_limitations(objective: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    out.push("lookahead_audit_not_run_for_optimization".to_string());
    // 训练窗兼作测试窗的预热 —— 仓位从训练窗延续到测试窗。
    out.push("positions_carry_over_from_the_training_window".to_string());
    out.push("result_is_memory_only_ttl_5min".to_string());
    if objective == "excess_return" {
        out.push("excess_return_equals_total_return_without_benchmark".to_string());
    }
    out
}

// ============================================================================
// The CSV export —— §8.10 的「导出 CSV」。
// ============================================================================

/// The CSV of an optimization result —— 一行一组参数。
pub fn optimize_csv(result: &OptimizeResult) -> String {
    let mut out = String::new();
    let windows = result.windows.len();
    let mut header =
        String::from("signature,params,robust_score,median,worst,total_trades,insufficient_trades");
    for index in 0..windows {
        header.push_str(&format!(
            ",window_{}_value,window_{}_return",
            index + 1,
            index + 1
        ));
    }
    out.push_str(&header);
    out.push('\n');
    for combination in &result.combinations {
        out.push_str(&format!(
            "{},{},{},{},{},{},{}",
            csv_cell(&combination.signature),
            csv_cell(&serde_json::to_string(&combination.params).unwrap_or_default()),
            combination.robust_score,
            combination.median,
            combination.worst,
            combination.total_trades,
            combination.insufficient_trades
        ));
        for index in 0..windows {
            let value = combination.window_values.get(index).copied().unwrap_or(0.0);
            let ret = combination
                .window_returns
                .get(index)
                .copied()
                .unwrap_or(0.0);
            out.push_str(&format!(",{value},{ret}"));
        }
        out.push('\n');
    }
    out
}

/// The CSV of a walk-forward result —— 一行一折。
pub fn walk_forward_csv(result: &WalkForwardResult) -> String {
    let mut out = String::from(
        "index,train_start,train_end,test_start,test_end,best_signature,best_params,is_score,oos_score,oos_return,oos_trades,included\n",
    );
    for fold in &result.folds {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{}\n",
            fold.index,
            fold.train_start,
            fold.train_end,
            fold.test_start,
            fold.test_end,
            csv_cell(&fold.best_signature),
            csv_cell(&serde_json::to_string(&fold.best_params).unwrap_or_default()),
            fold.is_score,
            fold.oos_score,
            fold.oos_return,
            fold.oos_trades,
            fold.included
        ));
    }
    out
}

/// One CSV cell —— 带引号，内部引号翻倍。
fn csv_cell(raw: &str) -> String {
    format!("\"{}\"", raw.replace('"', "\"\""))
}

// ============================================================================
// The task plumbing.
// ============================================================================

/// Persist a progress step.
async fn set_progress(db: &PgPool, task_id: Uuid, progress: i32) {
    let _ = sqlx::query("UPDATE backtest_tasks SET progress = $1 WHERE id = $2")
        .bind(progress)
        .bind(task_id)
        .execute(db)
        .await;
}

/// Mark the task failed and notify the owner.
async fn fail(db: &PgPool, task_id: Uuid, user_id: Uuid, err: &AppError) {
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
        "参数优化失败",
        Some(&message),
        Some(&format!("/optimize/{task_id}")),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::backtest::{BacktestCost, CreateBacktestRequest};
    use chrono::NaiveDate;

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn base(start: NaiveDate, end: NaiveDate) -> CreateBacktestRequest {
        CreateBacktestRequest {
            strategy_id: None,
            strategy_ref: None,
            params: serde_json::json!({}),
            universe: vec![],
            start_date: start,
            end_date: end,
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

    fn grid(pairs: &[(&str, &[i64])]) -> BTreeMap<String, Vec<Value>> {
        let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (name, values) in pairs {
            out.insert(
                (*name).to_string(),
                values.iter().map(|v| serde_json::json!(v)).collect(),
            );
        }
        out
    }

    fn optimize_request(
        objective: &str,
        grid: BTreeMap<String, Vec<Value>>,
        k_folds: Option<usize>,
    ) -> OptimizeRequest {
        OptimizeRequest {
            base: base(d(2024, 1, 1), d(2024, 12, 31)),
            grid,
            objective: objective.to_string(),
            k_folds,
        }
    }

    #[test]
    fn the_plan_refuses_a_degenerate_objective() {
        // win_rate 可以靠「只赚一点点、亏一大截」刷高 —— 拿它当主目标，
        // 优化器会去拟合噪声（方案 §8.10）。
        let err = plan_optimize(&optimize_request(
            "win_rate",
            grid(&[("window", &[10, 20])]),
            None,
        ))
        .expect_err("it must be refused");
        assert!(matches!(err, AppError::ValidationStrategyConfig(_)));
    }

    #[test]
    fn the_plan_refuses_an_objective_the_engine_cannot_compute() {
        let err = plan_optimize(&optimize_request(
            "long_short_ratio",
            grid(&[("window", &[10, 20])]),
            None,
        ))
        .expect_err("it must be refused");
        assert!(matches!(err, AppError::ValidationStrategyConfig(_)));
    }

    #[test]
    fn the_plan_refuses_a_bad_fold_count() {
        for folds in [1usize, 7] {
            let err = plan_optimize(&optimize_request(
                "sharpe",
                grid(&[("window", &[10, 20])]),
                Some(folds),
            ))
            .expect_err("it must be refused");
            assert!(matches!(err, AppError::ValidationOutOfRange));
        }
    }

    #[test]
    fn the_plan_splits_the_window_into_non_overlapping_windows() {
        let plan = plan_optimize(&optimize_request(
            "sharpe",
            grid(&[("window", &[10, 20, 30])]),
            Some(4),
        ))
        .expect("a plan");
        assert_eq!(plan.windows.len(), 4);
        for pair in plan.windows.windows(2) {
            assert!(
                pair[0].end < pair[1].start,
                "{:?} overlaps {:?}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(plan.combinations.len(), 3);
        assert_eq!(plan.total_runs, 3);
    }

    #[test]
    fn the_plan_refuses_an_oversized_grid() {
        let mut wide: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for i in 0..60 {
            wide.insert(
                format!("p{i}"),
                (0..40).map(|v| serde_json::json!(v)).collect(),
            );
        }
        let err =
            plan_optimize(&optimize_request("sharpe", wide, None)).expect_err("it must be refused");
        assert!(matches!(err, AppError::ValidationTooLarge(_)));
    }

    #[test]
    fn the_walk_forward_plan_fails_when_the_window_cannot_cover_one_fold() {
        let req = WalkForwardRequest {
            base: base(d(2024, 1, 1), d(2024, 2, 1)),
            grid: grid(&[("window", &[10, 20])]),
            objective: "sharpe".into(),
            train_days: None,
            test_days: None,
            step_days: None,
        };
        // ★ 区间不足 → **直接失败**（方案 §8.10 不静默降折）。
        let err = plan_walk_forward(&req).expect_err("it must fail");
        assert!(matches!(err, AppError::ValidationTooLarge(_)));
    }

    #[test]
    fn the_walk_forward_plan_counts_the_runs() {
        let req = WalkForwardRequest {
            base: base(d(2024, 1, 1), d(2026, 12, 31)),
            grid: grid(&[("window", &[10, 20])]),
            objective: "sharpe".into(),
            train_days: Some(252),
            test_days: Some(63),
            step_days: Some(63),
        };
        let plan = plan_walk_forward(&req).expect("a plan");
        assert!(!plan.folds.is_empty());
        assert_eq!(plan.total_runs, plan.combinations.len() * plan.folds.len());
        // 每折的测试窗都在训练窗**之后**（防泄漏）。
        for fold in &plan.folds {
            assert_eq!(fold.test_start, fold.train_end + chrono::Duration::days(1));
        }
    }

    #[test]
    fn the_csv_cell_quotes_and_doubles_the_quotes() {
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("a\"b"), "\"a\"\"b\"");
    }
}
