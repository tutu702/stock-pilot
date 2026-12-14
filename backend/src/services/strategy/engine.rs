//! The selection engine — run a strategy against the whole market.
//!
//! The flow is: resolve the effective configuration, load the history the
//! strategy needs, filter the universe, evaluate the entry conditions,
//! score the survivors and return them ordered.

use std::collections::BTreeMap;
use std::time::Instant;

use chrono::NaiveDate;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

use super::cache;
use super::data;
use super::eval::{evaluate, EvalOutcome};
use super::factors::FactorCtx;
use super::filters::{passes, InstrumentFacts};
use super::overrides::{self, OverridePayload};
use super::registry::{RegisteredStrategy, Registry};
use super::scoring;
use super::types::{
    BasicFilter, Comparator, Params, ScoreDirection, StrategyCondition, StrategyDefinition,
};

/// Everything a run needs.
#[derive(Debug, Clone, Default)]
pub struct RunRequest {
    pub strategy_id: String,
    pub params: Option<Params>,
    pub as_of: Option<String>,
    pub limit: Option<usize>,
    pub order_by: Option<String>,
    pub descending: Option<bool>,
}

/// One matched instrument.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyRow {
    pub code: String,
    pub name: String,
    pub price: Option<f64>,
    pub change_pct: Option<f64>,
    pub amount: Option<f64>,
    pub turnover_pct: Option<f64>,
    pub market_cap: Option<f64>,
    pub score: f64,
    pub reasons: Vec<String>,
    /// The strategy's **scoring factors' values** for this symbol.
    ///
    /// ★ 表里按**因子**列展示（参考图里的 RSI14 / 60D 动量 那些列）——
    ///   那些列就是**策略自己的评分因子**，不是另算一套口径。值直接取自
    ///   打分时用的那一份（`scan` 里 `ctx.latest` 算的），所以表里的因子
    ///   值与排序用的分数**必然**同源。
    #[serde(default)]
    pub factors: BTreeMap<String, Option<f64>>,
    /// 量比（`daily_metrics.vol_ratio_5d`）—— 当日成交量 / 前五日均量。
    #[serde(default)]
    pub vol_ratio: Option<f64>,
    /// 连板（`daily_metrics.consecutive_limit_ups`）。
    #[serde(default)]
    pub limit_ups: Option<i32>,
    /// The **entry signals** that fired for this symbol (last bar).
    ///
    /// ★ 入场信号是 **AND**（§7.1）—— 命中的那条策略自身条件之外，
    ///   这里列出**哪些信号**也为真，用户才知道「为什么是它」。
    #[serde(default)]
    pub signals: Vec<String>,
}

/// The result of one strategy run.
#[derive(Debug, Clone, Serialize)]
pub struct RunOutcome {
    pub strategy_id: String,
    pub as_of: NaiveDate,
    pub rows: Vec<StrategyRow>,
    /// Number of matches before the result was truncated.
    pub total: usize,
    /// Effective weights of the scoring factors.
    pub weights: BTreeMap<String, f64>,
    pub elapsed_ms: i64,
}

/// The configuration a run actually uses.
#[derive(Debug, Clone)]
pub struct EffectiveConfig {
    pub params: Params,
    pub basic_filter: BasicFilter,
    pub scoring: BTreeMap<String, f64>,
    pub scoring_directions: BTreeMap<String, ScoreDirection>,
    pub display_limit: Option<usize>,
}

/// Resolve the effective configuration of a strategy.
///
/// Parameters are layered strategy defaults → stored overrides → request
/// parameters. The baseline filter is layered engine defaults → strategy
/// declaration → stored overrides.
pub fn resolve_config(
    def: &StrategyDefinition,
    stored: &OverridePayload,
    request_params: Option<&Params>,
) -> EffectiveConfig {
    let mut params = def.default_params();
    if let Some(stored_params) = &stored.params {
        for (k, v) in stored_params {
            params.insert(k.clone(), v.clone());
        }
    }
    if let Some(request_params) = request_params {
        for (k, v) in request_params {
            params.insert(k.clone(), v.clone());
        }
    }

    let basic_filter = BasicFilter::engine_defaults()
        .merge(&def.basic_filter)
        .merge(&stored.basic_filter.clone().unwrap_or_default());

    let scoring = if stored.scoring_replace.unwrap_or(false) {
        stored.scoring.clone().unwrap_or_default()
    } else {
        let mut merged = def.scoring.clone();
        if let Some(over) = &stored.scoring {
            for (k, v) in over {
                merged.insert(k.clone(), *v);
            }
        }
        merged
    };

    let mut scoring_directions = def.scoring_directions.clone();
    if let Some(over) = &stored.scoring_directions {
        for (k, v) in over {
            scoring_directions.insert(k.clone(), *v);
        }
    }

    EffectiveConfig {
        params,
        basic_filter,
        scoring,
        scoring_directions,
        display_limit: stored.display_limit,
    }
}

/// A strategy that is ready to run — its definition, its effective
/// configuration and the trading day it runs on.
pub struct Prepared {
    pub def: StrategyDefinition,
    pub config: EffectiveConfig,
    pub as_of: NaiveDate,
    pub bars: usize,
}

/// Resolve everything a run needs except the market data.
pub async fn prepare(
    db: &PgPool,
    registry: &Registry,
    user_id: Uuid,
    req: &RunRequest,
) -> AppResult<Prepared> {
    let registered = registry
        .get(&req.strategy_id)
        .ok_or(AppError::NotFoundStrategy)?;
    let def = registered.def.clone();

    let stored = overrides::load(db, user_id, &req.strategy_id).await?;
    let config = resolve_config(&def, &stored, req.params.as_ref());

    let as_of = match &req.as_of {
        Some(raw) => {
            NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| AppError::ValidationRequired)?
        }
        None => data::latest_trade_date(db)
            .await?
            .ok_or(AppError::StrategyNoMarketData)?,
    };

    let bars = super::registry::required_history_bars(&def, &config.params);
    Ok(Prepared {
        def,
        config,
        as_of,
        bars,
    })
}

/// Run one strategy and store the result in the cache.
pub async fn run(
    db: &PgPool,
    registry: &Registry,
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    user_id: Uuid,
    req: &RunRequest,
) -> AppResult<RunOutcome> {
    let prepared = prepare(db, registry, user_id, req).await?;
    let market =
        data::load_window(db, prepared.as_of, prepared.bars, &prepared.def.asset_types).await?;
    run_with_market(db, runtime, user_id, req, &prepared, &market).await
}

/// Run one strategy against an already loaded market.
pub async fn run_with_market(
    db: &PgPool,
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    user_id: Uuid,
    req: &RunRequest,
    prepared: &Prepared,
    market: &data::MarketData,
) -> AppResult<RunOutcome> {
    let started = Instant::now();
    let def = &prepared.def;
    let config = &prepared.config;

    // A \`.py\` carrier has no legacy condition tree — its entry mask comes
    // from the Python runtime (§7.9.7).
    // ★ 信号在 Rust 侧解析并编译（方案 §7.1）—— 引用了不存在的信号
    //   直接报错，**不**当成「没有信号」继续跑。
    let signals = super::signal::resolve_for(db, def).await?;
    let (mask, fired) = if def.code_sha256.is_some() {
        let (mask, fired) =
            evaluate_python_mask(runtime, market, def, &config.params, &signals).await?;
        (Some(mask), fired)
    } else {
        (None, BTreeMap::new())
    };

    let mut candidates = scan(market, def, config, mask.as_ref())?;
    let total = candidates.len();

    // ★ 表里的展示列：**量比 / 连板**（`daily_metrics`）与**命中的信号**。
    //   量比 / 连板只查**命中的票**（不是全市场）—— 表里就这些行。
    //   ★ `daily_metrics` 是日更派生的：缺行 ⇒ `None` ⇒ 前端显示「—」
    //   （**不拿别的日期的值顶**，那是混口径）。
    attach_daily_metrics(db, prepared.as_of, &mut candidates).await?;
    for candidate in &mut candidates {
        if let Some(list) = fired.get(&candidate.code) {
            candidate.signals = list.clone();
        }
    }

    let values: Vec<BTreeMap<String, Option<f64>>> =
        candidates.iter().map(|c| c.factors.clone()).collect();
    let outcome = scoring::apply(&values, &config.scoring, &config.scoring_directions);

    let mut scored: Vec<(StrategyRow, f64)> = candidates
        .into_iter()
        .zip(outcome.scores)
        .map(|(c, score)| (c.into_row(score), score))
        .collect();

    let descending = req.descending.unwrap_or(true);
    let order_by = req.order_by.clone().unwrap_or_else(|| "score".to_string());
    sort_rows(&mut scored, &order_by, descending);

    let limit = config
        .display_limit
        .filter(|n| *n > 0)
        .or(req.limit)
        .unwrap_or(usize::MAX);
    let rows: Vec<StrategyRow> = scored.into_iter().take(limit).map(|(row, _)| row).collect();

    let elapsed_ms = started.elapsed().as_millis() as i64;
    let result = RunOutcome {
        strategy_id: req.strategy_id.clone(),
        as_of: prepared.as_of,
        rows,
        total,
        weights: outcome.weights,
        elapsed_ms,
    };

    let rows_json = serde_json::to_value(&result.rows)
        .map_err(|e| AppError::Internal(format!("serialize rows: {e}")))?;
    cache::save(
        db,
        user_id,
        &req.strategy_id,
        prepared.as_of,
        &rows_json,
        total,
        elapsed_ms,
    )
    .await?;

    Ok(result)
}

/// The outcome of a batch run.
#[derive(Debug, Clone, Serialize)]
pub struct RunAllOutcome {
    pub as_of: Option<NaiveDate>,
    /// Hit count per strategy.
    pub results: BTreeMap<String, RunAllEntry>,
    /// Strategies that failed, with the reason.
    pub errors: Vec<RunAllError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunAllEntry {
    pub total: usize,
    pub elapsed_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunAllError {
    pub strategy_id: String,
    pub error: String,
}

/// Narrow the scan to the strategies the user picked (方案 §10.3).
///
/// ★ 纯函数（零 IO）—— 这条口径能单测钉死：
///   - `None`  = 全部匹配的（没给筛选 = 不筛）；
///   - `Some(ids)` = **只**跑列表里的，且**按 ids 的顺序** ——
///     「策略池」弹窗里排的次序就是扫描次序；
///   - `Some([])` = 一个都不跑（空集与「没给」是两件事）。
fn select_for_scan<'a>(
    strategies: Vec<&'a RegisteredStrategy>,
    ids: Option<&[String]>,
) -> Vec<&'a RegisteredStrategy> {
    let Some(ids) = ids else {
        return strategies;
    };
    let wanted: Vec<&str> = ids.iter().map(|s| s.as_str()).collect();
    let mut picked: Vec<&'a RegisteredStrategy> = strategies
        .into_iter()
        .filter(|s| wanted.contains(&s.def.id.as_str()))
        .collect();
    picked.sort_by_key(|s| {
        wanted
            .iter()
            .position(|id| *id == s.def.id.as_str())
            .unwrap_or(usize::MAX)
    });
    picked
}

/// Run every strategy that matches the filters. A failing strategy does
/// not stop the others.
///
/// ★ `strategy_ids` 把范围**收窄**到用户勾选的那些（方案 §10.3）：
///   `None` = 全部匹配的；`Some(ids)` = 只跑列表里的（顺序按 ids 的
///   顺序 —— 「策略池」弹窗里拖出来的次序就是扫描次序）。
pub async fn run_all(
    db: &PgPool,
    registry: &Registry,
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    user_id: Uuid,
    asset_type: Option<&str>,
    timeframe: Option<&str>,
    as_of: Option<&str>,
    strategy_ids: Option<&[String]>,
) -> AppResult<RunAllOutcome> {
    let strategies = select_for_scan(registry.list(asset_type, timeframe, false), strategy_ids);
    let mut results = BTreeMap::new();
    let mut errors = Vec::new();
    let mut last_date = None;

    // Every strategy is prepared first so the market window is loaded
    // once for the whole batch instead of once per strategy.
    let mut prepared: Vec<(RunRequest, Prepared)> = Vec::new();
    for strategy in &strategies {
        let req = RunRequest {
            strategy_id: strategy.def.id.clone(),
            as_of: as_of.map(|s| s.to_string()),
            ..Default::default()
        };
        match prepare(db, registry, user_id, &req).await {
            Ok(p) => prepared.push((req, p)),
            Err(e) => errors.push(RunAllError {
                strategy_id: strategy.def.id.clone(),
                error: e.to_string(),
            }),
        }
    }

    if prepared.is_empty() {
        return Ok(RunAllOutcome {
            as_of: None,
            results,
            errors,
        });
    }

    let bars = prepared.iter().map(|(_, p)| p.bars).max().unwrap_or(60);
    let asset_types: Vec<String> = prepared
        .iter()
        .flat_map(|(_, p)| p.def.asset_types.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let as_of = prepared[0].1.as_of;
    let market = data::load_window(db, as_of, bars, &asset_types).await?;

    for (req, p) in prepared {
        match run_with_market(db, runtime, user_id, &req, &p, &market).await {
            Ok(outcome) => {
                last_date = Some(outcome.as_of);
                results.insert(
                    req.strategy_id.clone(),
                    RunAllEntry {
                        total: outcome.total,
                        elapsed_ms: outcome.elapsed_ms,
                    },
                );
            }
            Err(e) => errors.push(RunAllError {
                strategy_id: req.strategy_id.clone(),
                error: e.to_string(),
            }),
        }
    }

    Ok(RunAllOutcome {
        as_of: last_date,
        results,
        errors,
    })
}

/// A matched instrument before it is turned into a response row.
struct Candidate {
    code: String,
    name: String,
    price: f64,
    change_pct: Option<f64>,
    amount: f64,
    turnover_pct: Option<f64>,
    market_cap: Option<f64>,
    reasons: Vec<String>,
    factors: BTreeMap<String, Option<f64>>,
    /// 量比（`daily_metrics`）—— 扫描后统一挂上。
    vol_ratio: Option<f64>,
    /// 连板（`daily_metrics`）—— 扫描后统一挂上。
    limit_ups: Option<i32>,
    /// 命中的入场信号 —— 扫描后统一挂上。
    signals: Vec<String>,
}

impl Candidate {
    fn into_row(self, score: f64) -> StrategyRow {
        StrategyRow {
            code: self.code,
            name: self.name,
            price: finite(self.price),
            change_pct: self.change_pct.and_then(finite),
            amount: finite(self.amount),
            turnover_pct: self.turnover_pct.and_then(finite),
            market_cap: self.market_cap.and_then(finite),
            score: finite(score).unwrap_or(0.0),
            reasons: self.reasons,
            factors: self.factors,
            vol_ratio: self.vol_ratio,
            limit_ups: self.limit_ups,
            signals: self.signals,
        }
    }
}

/// Replace a non-finite value with `None` so the response stays valid JSON.
fn finite(value: f64) -> Option<f64> {
    if value.is_finite() {
        Some(value)
    } else {
        None
    }
}

/// Filter the universe and evaluate the entry conditions.
fn scan(
    market: &data::MarketData,
    def: &StrategyDefinition,
    config: &EffectiveConfig,
    mask: Option<&BTreeMap<String, bool>>,
) -> AppResult<Vec<Candidate>> {
    // A `.py` strategy carries **no** legacy condition tree — its entry mask
    // comes from the Python sidecar (§7.9). A **missing** mask must fail
    // loudly: silently matching every candidate would turn "no signal" into
    // "every stock is a buy".
    //
    // ★ The check is on the **mask**, not on `def.entry`. A `.py` strategy
    //   never has `def.entry` — so checking that field rejects the
    //   strategy **even when the sidecar already produced the mask**, and
    //   the screener's whole `.py` path is dead.
    if def.code_sha256.is_some() && mask.is_none() {
        return Err(AppError::UpstreamStrategyRuntime(format!(
            "策略 {} 是 .py 载体,entry 掩码必须由 Python 运行时提供",
            def.id
        )));
    }
    let items: Vec<(&String, &data::SymbolSeries)> = market.series.iter().collect();
    let filter = config.basic_filter.clone();
    let entry = def
        .entry
        .as_ref()
        .map(|c| super::types::substitute_params(c, &config.params));

    let candidates: Vec<Candidate> = items
        .par_iter()
        .filter_map(|(code, series)| {
            let profile = market.profiles.get(*code)?;
            let last = series.bars.last()?;
            let facts = InstrumentFacts {
                code: profile.code.clone(),
                name: profile.name.clone(),
                asset_type: profile.asset_type.clone(),
                board: super::filters::board_of(&profile.code),
                price: last.close,
                amount: last.amount,
                turnover_pct: last.turnover_pct,
                market_cap: profile.total_shares.map(|s| last.close * s),
                float_cap: profile.float_shares.map(|s| last.close * s),
                is_st: profile.is_st || super::filters::is_st_name(&profile.name),
            };
            if !passes(&filter, &facts) {
                return None;
            }

            let ctx = FactorCtx::with_profile(
                &series.bars,
                crate::services::strategy::factors::ProfileFacts {
                    pe_ttm: profile.pe_ttm,
                    pb: profile.pb,
                    market_cap: facts.market_cap,
                    float_cap: facts.float_cap,
                },
            );
            // The \`.py\` carrier's mask comes from the Python runtime; the
            // legacy carrier evaluates its condition tree in Rust.
            let outcome = match (mask, &entry) {
                (Some(mask), _) => {
                    let matched = mask.get(*code).copied().unwrap_or(false);
                    EvalOutcome {
                        matched,
                        ..Default::default()
                    }
                }
                (None, Some(cond)) => evaluate(cond, &ctx),
                (None, None) => EvalOutcome {
                    matched: true,
                    ..Default::default()
                },
            };
            if !outcome.matched {
                return None;
            }

            let mut factors = BTreeMap::new();
            for factor in config.scoring.keys() {
                factors.insert(factor.clone(), ctx.latest(factor, &Params::new()));
            }

            Some(Candidate {
                code: profile.code.clone(),
                name: profile.name.clone(),
                price: last.close,
                change_pct: ctx.latest("change_pct", &Params::new()),
                amount: last.amount,
                turnover_pct: last.turnover_pct,
                market_cap: facts.market_cap,
                reasons: outcome.reasons,
                factors,
                vol_ratio: None,
                limit_ups: None,
                signals: Vec::new(),
            })
        })
        .collect::<Vec<_>>();
    Ok(candidates)
}

/// 把 `daily_metrics` 的**量比 / 连板**挂到命中的票上（一次查询）。
///
/// ★ 只查**命中的票** + **当天的**那一行：
///   - 全市场查一遍是白费（表里就这些行）；
///   - 取别的日期的值 = 混口径（价格是当天的、量比是三天前的）——
///     **宁可显示「—」**。
async fn attach_daily_metrics(
    db: &PgPool,
    as_of: NaiveDate,
    candidates: &mut [Candidate],
) -> AppResult<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let codes: Vec<String> = candidates.iter().map(|c| c.code.clone()).collect();
    let rows: Vec<(String, Option<f64>, Option<i32>)> = sqlx::query_as(
        "SELECT code, vol_ratio_5d::float8, consecutive_limit_ups
           FROM daily_metrics
          WHERE code = ANY($1) AND trade_date = $2",
    )
    .bind(&codes)
    .bind(as_of)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load daily metrics extras: {e}")))?;

    let mut extras: BTreeMap<String, (Option<f64>, Option<i32>)> = BTreeMap::new();
    for (code, vol_ratio, limit_ups) in rows {
        extras.insert(code, (vol_ratio, limit_ups));
    }
    for candidate in candidates.iter_mut() {
        if let Some((vol_ratio, limit_ups)) = extras.get(&candidate.code) {
            candidate.vol_ratio = *vol_ratio;
            candidate.limit_ups = *limit_ups;
        }
    }
    Ok(())
}

/// The entry mask of a \`.py\` strategy -- computed by the Python runtime.
///
/// The panel is a **long panel** (one row per symbol and date, 方案
/// §7.9.7): the backtest needs the mask of **every** day, and the screener
/// takes the last bar of it. The factors are materialised **on the Rust
/// side** (§7.2 第五条) -- the strategy only reads columns.
pub async fn evaluate_python_daily_mask(
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    market: &data::MarketData,
    def: &StrategyDefinition,
    params: &Params,
    signals: &super::signal::SignalSet,
) -> AppResult<(super::panel::LongPanel, BTreeMap<String, Vec<bool>>)> {
    let (panel, entry, _exit, _fired) =
        evaluate_python_masks(runtime, market, def, params, signals).await?;
    Ok((panel, entry))
}

/// The entry **and** exit masks of a `.py` strategy.
///
/// ★ 回测需要**两条**掩码：入场（进候选集合）与出场（显式下单卖出）。
///   出场不能靠「不进候选」表达 —— `liquidate_unmentioned=False` 的语义
///   是「没入选的持仓不动」，那样卖单根本不会发出去（方案 §8.4.1）。
pub async fn evaluate_python_masks(
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    market: &data::MarketData,
    def: &StrategyDefinition,
    params: &Params,
    signals: &super::signal::SignalSet,
) -> AppResult<(
    super::panel::LongPanel,
    BTreeMap<String, Vec<bool>>,
    Option<BTreeMap<String, Vec<bool>>>,
    BTreeMap<String, Vec<String>>,
)> {
    // ★ 信号的依赖列进面板（方案 §7.1）—— 少了它们，信号的表达式会缺列。
    let mut panel = super::panel::build_long_panel(market, def, params, &signals.columns());
    if panel.is_empty() {
        return Err(AppError::UpstreamStrategyRuntime(format!(
            "策略 {} 没有可求值的面板",
            def.id
        )));
    }
    let code = read_strategy_code(def)
        .ok_or_else(|| AppError::UpstreamStrategyRuntime(format!("策略 {} 缺少源码", def.id)))?;
    // ── The signals —— Rust 侧求值（方案 §7.1）─────────────────────────
    // 信号在 **Rust 侧**算（表达式是 §6.4 的 Polars 文本），求值成
    // `csg_*` 列随面板下发给 Python 侧；组合语义也在这一层落地：
    // 入场 AND、出场 OR。
    //
    // ★ 顺序是**契约**：求值 + 挂列必须发生在**组装请求之前** ——
    //   `MaskRequest.columns` 是一份快照，事后挂上去的列不会自己进去。
    //   列没进去时，策略读 `pl.col("csg_x")` 拿到的是 ColumnNotFound，
    //   报出来的是 502，看不出是「面板没带列」还是「策略写错了」。
    let series = super::signal::evaluate(&panel, &signals.all())?;
    super::signal::attach_columns(&mut panel, &series);
    let request = crate::adapters::strategy_runtime::MaskRequest {
        code,
        params: params.clone(),
        // The row keys are for diagnostics only -- the runtime answers with
        // a positional mask.
        symbols: panel
            .rows
            .iter()
            .map(|row| format!("{}|{}", row.symbol, row.date))
            .collect(),
        columns: panel.columns.clone(),
        // The panel is a **date/symbol/<column>** long table (the plan's
        // §7.2) — the date is an engine-provided column: a strategy that
        // does cross-sectional work (rank over the date) needs it.
        dates: panel
            .rows
            .iter()
            .map(|row| row.date.format("%Y-%m-%d").to_string())
            .collect(),
        entry: entry_point_of(def),
        exit: exit_point_of(def),
    };
    // ★ 契约自检：`csg_*` 列**必须**在请求的面板里，且**值**与面板一致
    //   （§7.1 第一条硬约定）。
    //
    //   比对**值**而不是只比「有没有这一列」：策略里写
    //   `pl.col("csg_x")` 会让 loader 把 `csg_x` 记进 `REQUIRED_FEATURES`，
    //   于是面板里**本来就有一列全 null 的 `csg_x`** —— 只查「在不在」
    //   查不出「挂上去的实值有没有进请求」。挂列发生在快照**之后**时，
    //   请求里是快照（null），面板里是实值，两者一比就露馅。
    for signal in signals.all() {
        let column = super::signal::column_name(&signal.id);
        let sent = request.columns.get(&column);
        let computed = panel.columns.get(&column);
        match (sent, computed) {
            (Some(a), Some(b)) if a == b => {}
            _ => {
                return Err(AppError::UpstreamStrategyRuntime(format!(
                    "信号 {} 的列 {} 没有随面板下发给策略运行时",
                    signal.id, column
                )));
            }
        }
    }
    let entry_refs: Vec<&super::signal::CompiledSignal> = signals.entry.iter().collect();
    let exit_refs: Vec<&super::signal::CompiledSignal> = signals.exit.iter().collect();
    let entry_signals = super::signal::entry_mask(&panel, &series, &entry_refs)?;
    let exit_signals = super::signal::exit_mask(&panel, &series, &exit_refs)?;

    // ★ 每个标的**命中了哪些入场信号**（最后一根 bar 为真的那些）——
    //   选股结果表的「信号」列就是它（参考图的同一列）。
    //   ★ 取**最后一根 bar**：选股看的是最新一根，信号的历史值没有意义。
    let fired = fired_entry_signals(
        &panel,
        &series,
        &entry_refs.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
    );

    let outcome = runtime.evaluate(&request).await?;
    if outcome.entry_mask.len() != panel.len() {
        return Err(AppError::UpstreamStrategyRuntime(format!(
            "策略 {} 的掩码长度与面板不一致",
            def.id
        )));
    }
    let per_symbol = panel.per_symbol_mask(&outcome.entry_mask);
    let exit_mask = match outcome.exit_mask {
        Some(mask) if mask.len() == panel.len() => Some(panel.per_symbol_mask(&mask)),
        Some(_) => {
            // The exit mask's length must match the panel — a mismatch means
            // the runtime evaluated a different panel. Refuse, don't guess.
            return Err(AppError::UpstreamStrategyRuntime(format!(
                "策略 {} 的出场掩码长度与面板不一致",
                def.id
            )));
        }
        None => None,
    };

    // ★ **组合语义**（方案 §7.1）：入场 = 策略条件 **AND** 全部声明的
    //   入场信号；出场 = 策略条件 **OR** 任一出场信号。
    //   策略没有 `filter_exit` 时，出场掩码**只**来自信号。
    let entry = if signals.entry.is_empty() {
        per_symbol
    } else {
        merge_masks(&per_symbol, &entry_signals, true)?
    };
    let exit = match (exit_mask, signals.exit.is_empty()) {
        (Some(python), true) => Some(python),
        (Some(python), false) => Some(merge_masks(&python, &exit_signals, false)?),
        (None, true) => None,
        (None, false) => Some(exit_signals),
    };
    Ok((panel, entry, exit, fired))
}

/// 每个标的命中的**入场信号**（最后一根 bar 为真的那些）。
///
/// ★ 入场信号是 **AND**（§7.1）—— 组合出来的掩码只说「全中」，说不出
///   「哪几条中了」。表里要显示的就是后者。
///
/// ★ 取**最后一根 bar**：选股看的是最新一根；信号的历史值没有意义。
fn fired_entry_signals(
    panel: &super::panel::LongPanel,
    series: &super::signal::SignalSeries,
    entry: &[String],
) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for signal in entry {
        let Some(values) = series.get(signal) else {
            continue;
        };
        let flags: Vec<bool> = values.iter().map(|v| v.unwrap_or(false)).collect();
        for (symbol, mask) in panel.per_symbol_mask(&flags) {
            if mask.last().copied().unwrap_or(false) {
                out.entry(symbol).or_default().push(signal.clone());
            }
        }
    }
    out
}

/// 两个「每只票一条序列」的掩码的合成 —— **AND** 或 **OR**。
///
/// ★ 标的集合与长度必须**完全一致**：不一致说明有一侧算的是另一张面板，
///   那种情况下合并出来的掩码是错的 —— 报错，不猜。
fn merge_masks(
    left: &BTreeMap<String, Vec<bool>>,
    right: &BTreeMap<String, Vec<bool>>,
    both: bool,
) -> AppResult<BTreeMap<String, Vec<bool>>> {
    let mut out: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    for (symbol, l) in left {
        let Some(r) = right.get(symbol) else {
            return Err(AppError::UpstreamStrategyRuntime(format!(
                "信号掩码与策略掩码的标的集合不一致: {symbol}"
            )));
        };
        if l.len() != r.len() {
            return Err(AppError::UpstreamStrategyRuntime(format!(
                "信号掩码与策略掩码的长度不一致: {symbol}"
            )));
        }
        let merged: Vec<bool> = l
            .iter()
            .zip(r.iter())
            .map(|(a, b)| if both { *a && *b } else { *a || *b })
            .collect();
        out.insert(symbol.clone(), merged);
    }
    Ok(out)
}

/// The snapshot mask of a \`.py\` strategy -- the last bar of every
/// instrument. This is what the screener filters on.
async fn evaluate_python_mask(
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    market: &data::MarketData,
    def: &StrategyDefinition,
    params: &Params,
    signals: &super::signal::SignalSet,
) -> AppResult<(BTreeMap<String, bool>, BTreeMap<String, Vec<String>>)> {
    let (panel, per_symbol, _exit, fired) =
        evaluate_python_masks(runtime, market, def, params, signals).await?;
    let mut out = BTreeMap::new();
    for (symbol, series) in per_symbol {
        let hit = series.last().copied().unwrap_or(false);
        out.insert(symbol, hit);
    }
    // The panel's row order is the authority -- an instrument without a
    // row is not selected.
    for row in &panel.rows {
        out.entry(row.symbol.clone()).or_insert(false);
    }
    Ok((out, fired))
}

/// The entry point the strategy declares -- the expression backend by default.
fn entry_point_of(def: &StrategyDefinition) -> String {
    match def.execution_backend {
        crate::services::strategy::types::ExecutionBackend::PythonHistoryLegacy => {
            "filter_history".to_string()
        }
        _ => "filter".to_string(),
    }
}

/// The optional exit entry point.
fn exit_point_of(def: &StrategyDefinition) -> Option<String> {
    match def.execution_backend {
        crate::services::strategy::types::ExecutionBackend::PythonHistoryLegacy => None,
        _ => Some("filter_exit".to_string()),
    }
}

/// The source of a \`.py\` strategy -- read from the registry's file.
fn read_strategy_code(def: &StrategyDefinition) -> Option<String> {
    let path = def.code_path.as_ref()?;
    std::fs::read_to_string(path).ok()
}

/// Order the scored rows.
fn sort_rows(rows: &mut [(StrategyRow, f64)], order_by: &str, descending: bool) {
    let key_of = |row: &StrategyRow, score: f64| -> f64 {
        match order_by {
            "score" => score,
            "price" => row.price.unwrap_or(f64::NEG_INFINITY),
            "change_pct" => row.change_pct.unwrap_or(f64::NEG_INFINITY),
            "amount" => row.amount.unwrap_or(f64::NEG_INFINITY),
            "turnover_pct" => row.turnover_pct.unwrap_or(f64::NEG_INFINITY),
            "market_cap" => row.market_cap.unwrap_or(f64::NEG_INFINITY),
            _ => f64::NEG_INFINITY,
        }
    };
    rows.sort_by(|a, b| {
        let ka = key_of(&a.0, a.1);
        let kb = key_of(&b.0, b.1);
        let ordering = ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal);
        let ordering = if descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering.then_with(|| a.0.code.cmp(&b.0.code))
    });
}

/// Parse an `as_of` parameter, rejecting anything but `YYYY-MM-DD`.
pub fn parse_as_of(raw: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| AppError::ValidationRequired)
}

/// Serialize the rows of a run for the cache.
pub fn rows_to_json(rows: &[StrategyRow]) -> AppResult<Value> {
    serde_json::to_value(rows).map_err(|e| AppError::Internal(format!("serialize rows: {e}")))
}

/// A leaf that compares a factor against a constant — used by the tests
/// and by callers that build a condition tree programmatically.
pub fn constant_leaf(factor: &str, op: Comparator, value: f64) -> StrategyCondition {
    StrategyCondition::Leaf(super::types::ConditionLeaf {
        factor: factor.to_string(),
        op,
        value: Some(Value::from(value)),
        value_factor: None,
        params: Params::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::types::ScoreDirection;

    fn def() -> StrategyDefinition {
        StrategyDefinition {
            id: "demo".into(),
            name: "demo".into(),
            description: String::new(),
            asset_types: vec!["stock".into()],
            timeframes: vec!["1d".into()],
            tags: Vec::new(),
            category: Default::default(),
            research_only: false,
            params: Vec::new(),
            basic_filter: BasicFilter::default(),
            entry: None,
            exit: None,
            stop_loss: None,
            take_profit: None,
            max_hold_days: None,
            lookback_days: None,
            scoring: BTreeMap::from([("rsi14".to_string(), 1.0)]),
            scoring_directions: BTreeMap::from([("rsi14".to_string(), ScoreDirection::Low)]),
            execution_backend: Default::default(),
            code_sha256: None,
            code_path: None,
            required_features: Default::default(),
            entry_signals: Vec::new(),
            exit_signals: Vec::new(),
        }
    }

    /// ★ 表里的「信号」列 = **最后一根 bar 为真**的那些入场信号。
    ///
    ///   入场信号是 **AND**（§7.1）—— 合成出来的掩码只说「全中」，
    ///   答不出「哪几条中了」。取**最后一根 bar**：选股看的是最新一根。
    #[test]
    fn the_fired_signals_are_the_ones_true_on_the_last_bar() {
        use chrono::NaiveDate;
        let d = |day: u32| NaiveDate::from_ymd_opt(2024, 1, day).unwrap();
        let panel = super::super::panel::LongPanel {
            rows: vec![
                super::super::panel::PanelRow {
                    symbol: "AAA".into(),
                    date: d(1),
                    bar_index: 0,
                },
                super::super::panel::PanelRow {
                    symbol: "AAA".into(),
                    date: d(2),
                    bar_index: 1,
                },
                super::super::panel::PanelRow {
                    symbol: "BBB".into(),
                    date: d(1),
                    bar_index: 0,
                },
                super::super::panel::PanelRow {
                    symbol: "BBB".into(),
                    date: d(2),
                    bar_index: 1,
                },
            ],
            columns: BTreeMap::new(),
        };
        let mut series: super::super::signal::SignalSeries = BTreeMap::new();
        // s1：AAA 的最后一根是 false，BBB 的最后一根是 true。
        series.insert(
            "s1".to_string(),
            vec![Some(true), Some(false), Some(true), Some(true)],
        );
        // s2：只在 BBB 的**第一根**为真 —— 不是最后一根 ⇒ 不算命中。
        series.insert(
            "s2".to_string(),
            vec![Some(false), Some(false), Some(true), Some(false)],
        );
        let fired = fired_entry_signals(&panel, &series, &["s1".to_string(), "s2".to_string()]);
        assert_eq!(fired.get("AAA"), None, "AAA 的最后一根没命中任何信号");
        assert_eq!(
            fired.get("BBB").map(|v| v.as_slice()),
            Some(&["s1".to_string()][..]),
            "只有最后一根为真的信号才算命中"
        );
    }

    #[test]
    fn request_parameters_win_over_stored_ones() {
        let d = def();
        let stored = OverridePayload {
            params: Some(BTreeMap::from([(
                "period".to_string(),
                serde_json::json!(10),
            )])),
            ..Default::default()
        };
        let request = BTreeMap::from([("period".to_string(), serde_json::json!(30))]);
        let cfg = resolve_config(&d, &stored, Some(&request));
        assert_eq!(cfg.params.get("period"), Some(&serde_json::json!(30)));
    }

    #[test]
    fn filter_layers_engine_defaults_strategy_and_override() {
        let mut d = def();
        d.basic_filter.price_min = Some(5.0);
        let stored = OverridePayload {
            basic_filter: Some(BasicFilter {
                price_min: Some(8.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.basic_filter.price_min, Some(8.0));
        // Untouched engine defaults survive.
        assert_eq!(cfg.basic_filter.price_max, Some(300.0));
    }

    #[test]
    fn scoring_replace_swaps_the_whole_table() {
        let mut d = def();
        d.scoring.insert("momentum20".to_string(), 0.5);
        let stored = OverridePayload {
            scoring: Some(BTreeMap::from([("rsi14".to_string(), 2.0)])),
            scoring_replace: Some(true),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.scoring.len(), 1);
        assert_eq!(cfg.scoring.get("rsi14"), Some(&2.0));
    }

    #[test]
    fn scoring_merge_keeps_the_default_factors() {
        let mut d = def();
        d.scoring.insert("momentum20".to_string(), 0.5);
        let stored = OverridePayload {
            scoring: Some(BTreeMap::from([("rsi14".to_string(), 2.0)])),
            ..Default::default()
        };
        let cfg = resolve_config(&d, &stored, None);
        assert_eq!(cfg.scoring.len(), 2);
    }

    #[test]
    fn as_of_must_be_a_date() {
        assert!(parse_as_of("2024-01-02").is_ok());
        assert!(parse_as_of("not-a-date").is_err());
    }

    /// ★ 「策略池」弹窗勾选的策略 = 扫描的范围（方案 §10.3）。
    ///
    /// 三条口径：**没给 = 不筛** · **给了 = 只跑这些** · **空集 = 一个都不跑**
    /// —— 空集与「没给」是两件事，混淆了就会「取消了勾选却全跑了」。
    #[test]
    fn the_scan_scope_is_narrowed_by_the_picked_ids() {
        fn one(id: &str) -> RegisteredStrategy {
            let mut d = def();
            d.id = id.to_string();
            RegisteredStrategy {
                def: d,
                source: super::super::types::StrategySource::Custom,
                path: std::path::PathBuf::from(format!("/tmp/{id}.py")),
            }
        }
        let a = one("a");
        let b = one("b");
        let c = one("c");
        let pool = vec![&a, &b, &c];

        // 没给 → 全跑。
        assert_eq!(select_for_scan(pool.clone(), None).len(), 3);

        // 给了 → 只跑这些，且**按 ids 的顺序**（扫描次序 = 弹窗里排的次序）。
        let picked = select_for_scan(pool.clone(), Some(&["c".to_string(), "a".to_string()]));
        let ids: Vec<&str> = picked.iter().map(|s| s.def.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "a"]);

        // 空集 → 一个都不跑（不是「全跑」）。
        assert!(select_for_scan(pool, Some(&[])).is_empty());
    }

    // ── csg_* 列必须随面板下发给 Python 侧（方案 §7.1 第一条硬约定）──

    /// A runtime that keeps the request it was handed.
    struct RecordingRuntime {
        seen: std::sync::Mutex<Option<crate::adapters::strategy_runtime::MaskRequest>>,
    }

    #[async_trait::async_trait]
    impl crate::adapters::strategy_runtime::StrategyRuntime for RecordingRuntime {
        async fn evaluate(
            &self,
            request: &crate::adapters::strategy_runtime::MaskRequest,
        ) -> AppResult<crate::adapters::strategy_runtime::MaskOutcome> {
            let rows = request
                .columns
                .values()
                .next()
                .map(|v| v.len())
                .unwrap_or(0);
            *self.seen.lock().expect("lock") = Some(request.clone());
            Ok(crate::adapters::strategy_runtime::MaskOutcome {
                ok: true,
                entry_mask: vec![true; rows],
                exit_mask: None,
                warnings: Vec::new(),
                errors: Vec::new(),
            })
        }

        async fn probe(
            &self,
            _request: &crate::adapters::strategy_runtime::ProbeRequest,
        ) -> AppResult<crate::adapters::strategy_runtime::ProbeOutcome> {
            Err(AppError::Internal("the probe is not used here".into()))
        }
    }

    fn bar(close: f64) -> super::super::factors::Bar {
        super::super::factors::Bar {
            open: close,
            high: close,
            low: close,
            close,
            volume: 1000.0,
            amount: close * 1000.0,
            turnover_pct: Some(1.0),
        }
    }

    fn market() -> data::MarketData {
        let dates = vec![
            NaiveDate::from_ymd_opt(2024, 1, 2).expect("date"),
            NaiveDate::from_ymd_opt(2024, 1, 3).expect("date"),
        ];
        let series = data::SymbolSeries {
            code: "600000".into(),
            bars: vec![bar(20.0), bar(5.0)],
            dates,
        };
        let profile = data::InstrumentProfile {
            code: "600000".into(),
            name: "测试".into(),
            asset_type: "stock".into(),
            total_shares: Some(1_000.0),
            float_shares: Some(1_000.0),
            is_st: false,
            pe_ttm: None,
            pb: None,
        };
        data::MarketData {
            as_of: NaiveDate::from_ymd_opt(2024, 1, 3).expect("date"),
            profiles: [("600000".to_string(), profile)].into_iter().collect(),
            series: [("600000".to_string(), series)].into_iter().collect(),
        }
    }

    /// 编译一条信号 —— 表达式用的是面板的**列**（§7.1）。
    fn signal(id: &str) -> super::super::signal::CompiledSignal {
        let ctx = super::super::signal::compile_context();
        let outcome = crate::services::expr::compile("close > 10", &ctx);
        let compiled = outcome.compiled.expect("the expression compiles");
        super::super::signal::CompiledSignal {
            id: id.into(),
            kind: crate::models::signal::SignalKind::Entry,
            expression: "close > 10".into(),
            compiled,
        }
    }

    /// ★ 回归：csg_* 列必须**带着实值**进到 Python 侧的请求里。
    ///
    /// 这一条钉的是**顺序**：求值 + 挂列必须发生在组装请求**之前**。
    /// 挂晚了，请求里拿到的就是快照 —— 策略读到的是 null，掩码静默变空。
    #[tokio::test]
    async fn the_signal_columns_reach_the_strategy_runtime() {
        let dir = std::env::temp_dir().join(format!("stock-pilot-csg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let carrier = dir.join("demo.py");
        std::fs::write(&carrier, "META = {\"id\": \"demo\", \"name\": \"demo\"}\n").expect("write");

        let mut d = def();
        d.code_path = Some(carrier.clone());
        d.required_features = ["close".to_string(), "csg_s1".to_string()].into();
        d.entry_signals = vec!["s1".into()];

        let signals = super::super::signal::SignalSet {
            entry: vec![signal("s1")],
            exit: Vec::new(),
        };
        let runtime = RecordingRuntime {
            seen: std::sync::Mutex::new(None),
        };

        let outcome = evaluate_python_masks(&runtime, &market(), &d, &Params::new(), &signals)
            .await
            .expect("the masks are evaluated");
        assert_eq!(outcome.0.len(), 2, "the panel has one row per bar");

        let seen = runtime
            .seen
            .lock()
            .expect("lock")
            .clone()
            .expect("recorded");
        let column = seen.columns.get("csg_s1").expect("csg_s1 is on the panel");
        // close = 20 -> 命中；close = 5 -> 不命中。
        assert_eq!(
            column,
            &vec![Some(1.0), Some(0.0)],
            "the signal values must travel with the panel"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
