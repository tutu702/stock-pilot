//! 参数优化与样本外验证 —— 方案 §8.10（M7）。
//!
//! ★ **内核是纯函数**（零 async / 零 IO / 不碰 DB）：分折、稳健分、
//!   高原判据、收敛度、网格展开 —— 全部能单测钉死。**编排**（真跑
//!   N 次回测）在 `task.rs` 那边。
//!
//! ★ **为什么参数优化需要「稳健」而不是「最优」**：单窗口的最优参数
//!   往往只是**拟合了那一段行情**。K 段交叉验证 + 「0.6×中位数 +
//!   0.4×最差」的稳健分，就是在问「这个参数**一片**都还行吗」。
//!
//! ★ **退化目标**：`win_rate` / `avg_holding_days` / `n_trades`
//!   **不许**作主目标 —— 赢率可以靠「只赚一点点、亏一大截」刷高，
//!   交易次数可以靠「多交易」刷高。拿它们当主目标，优化器会去拟合
//!   噪声（方案 §8.10）。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// The objectives that may drive the search —— 方案 §8.10 的白名单。
pub const ALLOWED_OBJECTIVES: &[&str] = &[
    "sortino",
    "sharpe",
    "calmar",
    "annual_return",
    "total_return",
    "excess_return",
    "long_short_ratio",
    "mc_dd_p95",
];

/// The objectives that are **rejected** —— 退化目标（§8.10）。
pub const DEGENERATE_OBJECTIVES: &[&str] = &["win_rate", "avg_holding_days", "n_trades"];

/// The minimum number of trades over the whole grid —— 不足者**降序垫底**
/// 但**不静默剔除**（§8.10）。
pub const MIN_TRADES_TOTAL: u32 = 30;

/// The maximum number of grid combinations (§8.10).
pub const MAX_GRID_COMBINATIONS: usize = 2000;

/// The default number of the validation folds (K 段).
pub const DEFAULT_K_FOLDS: usize = 4;

/// The bounds of K (§8.10: 2..6).
pub const MIN_K_FOLDS: usize = 2;
pub const MAX_K_FOLDS: usize = 6;

/// The plateau threshold —— a neighbour that decays by more than this is
/// 「塌了」 (§8.10 的 5%).
pub const PLATEAU_DECAY: f64 = 0.05;

/// The fraction of the neighbours that must stay flat for a **plateau**
/// (§8.10 的 0.6).
pub const PLATEAU_RATIO: f64 = 0.6;

/// The minimum number of trades in an out-of-sample fold — below it the
/// fold is **skipped**, not mixed into the compounded return (§8.10).
pub const MIN_OOS_TRADES: u32 = 10;

/// The walk-forward defaults (自然日) —— §8.10.
pub const DEFAULT_TRAIN_DAYS: i64 = 252;
pub const DEFAULT_TEST_DAYS: i64 = 63;
pub const DEFAULT_STEP_DAYS: i64 = 63;

/// Whether an objective may drive the search.
pub fn is_allowed_objective(name: &str) -> bool {
    ALLOWED_OBJECTIVES.contains(&name)
}

/// Why an objective is refused.
pub fn objective_refusal(name: &str) -> Option<String> {
    if is_allowed_objective(name) {
        if UNSUPPORTED_OBJECTIVES.contains(&name) {
            return Some(format!(
                "{name} 在白名单里，但本引擎**算不出来**（方案 §8.10 / §6.6）：回测是**纯多头**、不做空，多空组合的分子能算、分母根本没有 —— 与其返回一个假的 0，不如直接拒绝"
            ));
        }
        return None;
    }
    if DEGENERATE_OBJECTIVES.contains(&name) {
        return Some(format!(
            "{name} 是**退化目标**，不许作主目标（方案 §8.10）：赢率可以靠「只赚一点点、亏一大截」刷高，交易次数可以靠「多交易」刷高 —— 拿它当主目标，优化器会去拟合噪声"
        ));
    }
    Some(format!(
        "{name} 不是白名单里的主目标（可选：{}）",
        ALLOWED_OBJECTIVES.join(" / ")
    ))
}

/// The robust score —— `0.6 × median + 0.4 × worst` (§8.10).
///
/// ★ 中位数与最差值**都要**：只看均值的话，一个「大部分窗口很好、
///   一个窗口巨亏」的组合会被平均掉。
pub fn robust_score(values: &[f64]) -> f64 {
    let clean: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if clean.is_empty() {
        return 0.0;
    }
    let mut sorted = clean;
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = median_of(&sorted);
    let worst = sorted[0];
    0.6 * median + 0.4 * worst
}

/// The median of a **sorted** slice.
fn median_of(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        return sorted[n / 2];
    }
    (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
}

/// One validation window (§8.10 的 K 段).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fold {
    pub index: usize,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// The K validation windows —— **互不重叠等分**.
///
/// ★ 不重叠是硬要求：窗口重叠会让「K 段独立验证」变成「同一段数据
///   数 K 遍」，稳健分就没有意义了。
pub fn split_folds(start: NaiveDate, end: NaiveDate, k: usize) -> Vec<Fold> {
    if k == 0 || end <= start {
        return Vec::new();
    }
    let total = (end - start).num_days();
    let step = total / k as i64;
    if step <= 0 {
        return Vec::new();
    }
    (0..k)
        .map(|index| {
            let fold_start = start + chrono::Duration::days(index as i64 * step);
            // The last fold ends on the window's end date.
            let fold_end = if index + 1 == k {
                end
            } else {
                fold_start + chrono::Duration::days(step - 1)
            };
            Fold {
                index,
                start: fold_start,
                end: fold_end,
            }
        })
        .collect()
}

/// The plateau kind —— `plateau` / `isolated_peak` (§8.10).
///
/// ★ **高原** = 参数**一片**都差不多好（稳）；**孤立峰** = 只有这一点
///   好、邻域立刻塌掉 —— 这是过拟合的**形状**。
/// ★ 输入是**一步邻域**的衰减比例（`(冠军 − 邻域) / 冠军`）。
pub fn plateau_kind(decays: &[f64]) -> &'static str {
    if decays.is_empty() {
        return "unknown";
    }
    let flat = decays
        .iter()
        .filter(|d| d.is_finite() && **d <= PLATEAU_DECAY)
        .count();
    if flat as f64 / decays.len() as f64 >= PLATEAU_RATIO {
        "plateau"
    } else {
        "isolated_peak"
    }
}

/// The convergence kind of the per-fold winners (§8.10).
pub fn convergence_kind(winners: &[String]) -> &'static str {
    if winners.is_empty() {
        return "unknown";
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for winner in winners {
        *counts.entry(winner.as_str()).or_insert(0) += 1;
    }
    let top = counts.values().copied().max().unwrap_or(0);
    if top == winners.len() {
        "unanimous"
    } else if top * 2 > winners.len() {
        "majority"
    } else {
        "scattered"
    }
}

/// The compounded out-of-sample return —— ∏(1 + r) − 1 (§8.10).
///
/// ★ 调用方**只把交易数足够的折**传进来：只有两三笔交易的折，方差
///   大到能把复利结果整个带偏 —— 宁可少一折，也不要污染复利。
pub fn compounded_oos(included: &[f64]) -> f64 {
    let mut acc = 1.0;
    for value in included {
        if !value.is_finite() {
            continue;
        }
        acc *= 1.0 + value;
    }
    acc - 1.0
}

/// The normalisation of the degradation (§8.10 的 `norm`).
///
/// ★ **本方案自定**（方案没写死）：`x / (1 + |x|)` —— 把任意实数压进
///   (-1, 1) 的单调变换，让「样本内 vs 样本外」的差可比。
pub fn normalize(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    value / (1.0 + value.abs())
}

/// The degradation —— `norm(mean IS) − norm(mean OOS)` (§8.10).
pub fn degradation(mean_is: f64, mean_oos: f64) -> f64 {
    normalize(mean_is) - normalize(mean_oos)
}

/// One walk-forward fold (§8.10).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WalkForwardFold {
    pub index: usize,
    /// The training window (inclusive).
    pub train_start: NaiveDate,
    pub train_end: NaiveDate,
    /// The out-of-sample window (inclusive) —— `train_end + 1` 防泄漏.
    pub test_start: NaiveDate,
    pub test_end: NaiveDate,
}

/// The walk-forward folds.
///
/// ★ **`test_start = train_end + 1`**（§8.10）：测试窗的第一天**不能**
///   是训练窗的最后一天 —— 那一天的数据在训练里已经见过。
/// ★ **区间不足就失败**（`Err`），不静默降折：把 train 缩短会让
///   「样本外」变成「样本内」，而报告里看不出来 —— 那比直接报错更坏。
pub fn walk_forward_folds(
    start: NaiveDate,
    end: NaiveDate,
    train_days: i64,
    test_days: i64,
    step_days: i64,
) -> AppResult<Vec<WalkForwardFold>> {
    if train_days <= 0 || test_days <= 0 || step_days <= 0 {
        return Err(AppError::ValidationOutOfRange);
    }
    let mut folds: Vec<WalkForwardFold> = Vec::new();
    let mut index = 0usize;
    loop {
        let train_start = start + chrono::Duration::days(index as i64 * step_days);
        let train_end = train_start + chrono::Duration::days(train_days - 1);
        let test_start = train_end + chrono::Duration::days(1);
        let test_end = test_start + chrono::Duration::days(test_days - 1);
        if test_end > end {
            break;
        }
        folds.push(WalkForwardFold {
            index,
            train_start,
            train_end,
            test_start,
            test_end,
        });
        index += 1;
    }
    if folds.is_empty() {
        let needed = train_days + test_days;
        let available = (end - start).num_days() + 1;
        return Err(AppError::ValidationTooLarge(format!(
            "区间不足覆盖一折训练 + 测试窗（需要 {needed} 天，只有 {available} 天）—— 请延长区间（方案 §8.10 不静默降折）"
        )));
    }
    Ok(folds)
}

/// The Cartesian product of a parameter grid.
///
/// ★ **上限 2000 组合**（§8.10）：网格是指数级的，不设上限就能把
///   机器跑满 —— 而且那基本一定是在拟合噪声。
pub fn grid_combinations(
    grid: &BTreeMap<String, Vec<serde_json::Value>>,
) -> AppResult<Vec<BTreeMap<String, serde_json::Value>>> {
    let mut names: Vec<&String> = grid.keys().collect();
    names.sort();
    let mut out: Vec<BTreeMap<String, serde_json::Value>> = vec![BTreeMap::new()];
    for name in names {
        let values = &grid[name];
        if values.is_empty() {
            return Err(AppError::ValidationRequired);
        }
        let mut next: Vec<BTreeMap<String, serde_json::Value>> = Vec::new();
        for base in &out {
            for value in values {
                let mut item = base.clone();
                item.insert(name.clone(), value.clone());
                next.push(item);
            }
            if next.len() > MAX_GRID_COMBINATIONS {
                return Err(AppError::ValidationTooLarge(format!(
                    "参数网格超过 {} 个组合 —— 请缩小网格（方案 §8.10 的上限）",
                    MAX_GRID_COMBINATIONS
                )));
            }
        }
        out = next;
    }
    Ok(out)
}

/// The signature of a parameter combination —— the per-fold winners are
/// compared by it (§8.10 的收敛度).
pub fn combination_signature(params: &BTreeMap<String, serde_json::Value>) -> String {
    params
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<String>>()
        .join(",")
}

// ============================================================================
// The objectives —— 口径写死在**窗口**上。
// ============================================================================

/// The objectives the whitelist names but this engine **cannot** compute.
///
/// ★ long_short_ratio 需要**做空** —— 我们的引擎是**纯多头**（§8.3：
///   只做多、不融资），分子（多头收益）算得出，分母（空头收益）根本没有。
///   §6.6 已经把「多空组合」标成 executable_short: false —— 这里是
///   同一件事的延续：**不许**悄悄返回 0 当作「多空比 = 0」。
/// ★ mc_dd_p95 是**蒙特卡洛**回撤分位（自助法）—— 本实现**算得出来**
///   （metrics::mc_drawdown_p95，种子写死 ⇒ 可复现），所以它**不在**
///   这个清单里。
pub const UNSUPPORTED_OBJECTIVES: &[&str] = &["long_short_ratio"];

/// The score of one window inside a report —— 方案 §8.10 的「验证窗」。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowScore {
    pub start: NaiveDate,
    pub end: NaiveDate,
    /// The objective's value inside the window.
    pub value: f64,
    /// The window's own total return —— 样本外复利用的是**它**。
    pub total_return: f64,
    /// The window's annualised return.
    pub annualized: f64,
    /// The window's maximum drawdown.
    pub max_drawdown: f64,
    /// The closed trades inside the window.
    pub trade_count: u32,
    /// The trading days inside the window.
    pub days: usize,
}

/// Score one window of a report under one objective —— **纯函数**。
///
/// ★ **窗口是「打分窗」，不是「另跑一遍回测」**：整条净值曲线只跑一次，
///   每个验证窗从这条曲线上切一段出来算分。这样做的两个理由：
///   ① 成本 —— K 段各自重跑会把回测次数乘 K；
///   ② **预热** —— 面板是从**请求区间**建的（没有更长的历史），单独跑
///     一个 63 天的窗，前 N 根 bar 的因子全是空（ma60 的话整窗都没
///     信号），那样的样本外分数是**假的**。
///   ★ 代价（如实写进 limitations）：仓位**跨窗延续** —— 窗与窗之间
///   不是完全独立的持仓。
pub fn score_window(
    report: &crate::services::backtest::types::BacktestReport,
    start: NaiveDate,
    end: NaiveDate,
    objective: &str,
) -> AppResult<WindowScore> {
    let slice: Vec<&crate::services::backtest::types::EquityPoint> = report
        .equity_curve
        .iter()
        .filter(|point| point.ts >= start && point.ts <= end)
        .collect();
    if slice.len() < 2 {
        return Err(AppError::DataInsufficient(format!(
            "验证窗 {start} → {end} 里的净值点不足 2 个 —— 这一段没有可打分的样本"
        )));
    }
    let owned: Vec<crate::services::backtest::types::EquityPoint> =
        slice.into_iter().cloned().collect();
    let returns = crate::services::backtest::metrics::daily_returns(&owned);
    let first = owned[0].equity;
    let last = owned[owned.len() - 1].equity;
    let total_return = if first > 0.0 { last / first - 1.0 } else { 0.0 };
    let annualized = if returns.is_empty() || total_return <= -1.0 {
        0.0
    } else {
        (1.0 + total_return)
            .powf(crate::services::backtest::metrics::TRADING_DAYS_PER_YEAR / returns.len() as f64)
            - 1.0
    };
    let max_drawdown = crate::services::backtest::metrics::drawdown(&owned);
    // The closed trades inside the window —— 卖出腿才算一次平仓。
    let trade_count = report
        .trades
        .iter()
        .filter(|trade| {
            trade.side == crate::services::backtest::types::TradeSide::Sell
                && trade.ts >= start
                && trade.ts <= end
        })
        .count() as u32;

    let value = objective_value(
        objective,
        &returns,
        total_return,
        annualized,
        max_drawdown,
        report.metrics.benchmark_total_return,
    )?;

    Ok(WindowScore {
        start,
        end,
        value,
        total_return,
        annualized,
        max_drawdown,
        trade_count,
        days: owned.len(),
    })
}

/// The objective's value from the window's own statistics —— **纯函数**。
///
/// ★ 口径逐条写死（§8.5 的纪律）：不许依赖任何库的默认实现，也不许
///   「算不出来就返回 0」—— 算不出来要**报错**。
pub fn objective_value(
    objective: &str,
    returns: &[f64],
    total_return: f64,
    annualized: f64,
    max_drawdown: f64,
    benchmark_total_return: f64,
) -> AppResult<f64> {
    match objective {
        "total_return" => Ok(total_return),
        "annual_return" => Ok(annualized),
        "sharpe" => Ok(crate::services::backtest::metrics::sharpe(returns)),
        "sortino" => Ok(crate::services::backtest::metrics::sortino(returns)),
        "calmar" => Ok(crate::services::backtest::metrics::calmar(
            annualized,
            max_drawdown,
        )),
        "excess_return" => Ok(total_return - benchmark_total_return),
        "mc_dd_p95" => Ok(crate::services::backtest::metrics::mc_drawdown_p95(returns)),
        other => Err(AppError::ValidationStrategyConfig(format!(
            "主目标 {other} 没有对应的计算口径（可选：{}）",
            ALLOWED_OBJECTIVES.join(" / ")
        ))),
    }
}

/// The median of a slice of values —— 不改变入参顺序的副本。
pub fn median(values: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    median_of(&sorted)
}

/// One scored parameter combination.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CombinationScore {
    /// The parameter overrides of this combination.
    pub params: BTreeMap<String, serde_json::Value>,
    /// The signature —— 收敛度与高原判据用它比对。
    pub signature: String,
    /// The per-window scores.
    pub windows: Vec<WindowScore>,
    /// 0.6 × median + 0.4 × worst（§8.10）。
    pub robust_score: f64,
    /// The median of the window values.
    pub median: f64,
    /// The worst window value.
    pub worst: f64,
    /// The closed trades summed over the windows.
    pub total_trades: u32,
    /// Whether the trade count is below MIN_TRADES_TOTAL ——
    /// **降序垫底但不静默剔除**（§8.10）。
    pub insufficient_trades: bool,
}

/// Summarize one combination's window scores —— **纯函数**。
pub fn summarize(
    params: BTreeMap<String, serde_json::Value>,
    windows: Vec<WindowScore>,
) -> CombinationScore {
    let values: Vec<f64> = windows.iter().map(|w| w.value).collect();
    let robust = robust_score(&values);
    let med = median(&values);
    let worst = values.iter().copied().fold(f64::INFINITY, f64::min);
    let total_trades: u32 = windows.iter().map(|w| w.trade_count).sum();
    CombinationScore {
        signature: combination_signature(&params),
        params,
        windows,
        robust_score: robust,
        median: med,
        worst: if worst.is_finite() { worst } else { 0.0 },
        total_trades,
        insufficient_trades: total_trades < MIN_TRADES_TOTAL,
    }
}

/// Rank the combinations —— 交易数不足的**垫底但不剔除**（§8.10）。
///
/// ★ 排序键：(交易数不足？, 稳健分降序)。同分时用签名兜底 ——
///   **排序必须稳定可复现**，否则两次跑出来的「冠军」可能不同。
pub fn rank(combinations: &mut [CombinationScore]) {
    combinations.sort_by(|a, b| {
        a.insufficient_trades
            .cmp(&b.insufficient_trades)
            .then_with(|| {
                b.robust_score
                    .partial_cmp(&a.robust_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.signature.cmp(&b.signature))
    });
}

/// The champion of the ranked combinations.
pub fn champion(combinations: &[CombinationScore]) -> Option<&CombinationScore> {
    combinations.first()
}

/// The one-step neighbourhood of the champion —— **纯函数**。
///
/// ★ 「一步邻域」= **只改一个参数**、且改到网格里**相邻**的那一档。
///   衰减比例 = (冠军 − 邻域) / 冠军；邻域比冠军**更好**时衰减记 0
///   （那说明冠军根本不是峰）。
/// ★ 冠军分 ≤ 0 时**算不出来**（除以负数没有意义）→ 返回 unknown。
pub fn plateau_of(
    champion_params: &BTreeMap<String, serde_json::Value>,
    grid: &BTreeMap<String, Vec<serde_json::Value>>,
    scored: &[CombinationScore],
) -> &'static str {
    let champion_score = scored
        .iter()
        .find(|c| &c.params == champion_params)
        .map(|c| c.robust_score)
        .unwrap_or(0.0);
    if champion_score <= 0.0 || !champion_score.is_finite() {
        return "unknown";
    }
    let mut decays: Vec<f64> = Vec::new();
    for (name, values) in grid {
        let Some(current) = champion_params.get(name) else {
            continue;
        };
        let Some(index) = values.iter().position(|v| v == current) else {
            continue;
        };
        let neighbours = [
            index.checked_sub(1),
            if index + 1 < values.len() {
                Some(index + 1)
            } else {
                None
            },
        ];
        for neighbour_index in neighbours.into_iter().flatten() {
            let mut neighbour = champion_params.clone();
            neighbour.insert(name.clone(), values[neighbour_index].clone());
            let Some(entry) = scored.iter().find(|c| c.params == neighbour) else {
                continue;
            };
            let decay = ((champion_score - entry.robust_score) / champion_score).max(0.0);
            decays.push(decay);
        }
    }
    plateau_kind(&decays)
}

/// The parameter drift of the per-fold champions —— **纯函数**。
///
/// ★ 「稳定 / 漂移」的判据用**同一个** 0.6 阈值（PLATEAU_RATIO）：
///   多数折选同一个参数组 ⇒ 稳定；否则 ⇒ 漂移。
pub fn parameter_drift(signatures: &[String]) -> &'static str {
    if signatures.is_empty() {
        return "unknown";
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for signature in signatures {
        *counts.entry(signature.as_str()).or_insert(0) += 1;
    }
    let top = counts.values().copied().max().unwrap_or(0);
    if top as f64 / signatures.len() as f64 >= PLATEAU_RATIO {
        "stable"
    } else {
        "drifting"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::backtest::types::{BacktestReport, TradeRow};

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    // ── M7：窗口打分 / 稳健分 / 高原判据 / 参数漂移 ──

    fn params_of(n: i64) -> BTreeMap<String, serde_json::Value> {
        let mut map = BTreeMap::new();
        map.insert("window".to_string(), serde_json::json!(n));
        map
    }

    fn window(value: f64, trades: u32) -> WindowScore {
        WindowScore {
            start: d(2026, 1, 1),
            end: d(2026, 3, 31),
            value,
            total_return: value,
            annualized: value,
            max_drawdown: 0.1,
            trade_count: trades,
            days: 60,
        }
    }

    fn report(equity: Vec<(NaiveDate, f64)>, trades: Vec<TradeRow>) -> BacktestReport {
        use crate::services::backtest::types::{BacktestMetrics, EquityPoint, HoldingsSummary};
        BacktestReport {
            metrics: BacktestMetrics {
                total_return: 0.0,
                annualized: 0.0,
                max_drawdown: 0.0,
                sharpe: 0.0,
                win_rate: 0.0,
                trade_count: trades.len() as u32,
                avg_holding_days: 0.0,
                benchmark_total_return: 0.0,
                alpha: 0.0,
                mc_dd_p50: 0.0,
                mc_dd_p95: 0.0,
            },
            equity_curve: equity
                .into_iter()
                .map(|(ts, equity)| EquityPoint {
                    ts,
                    equity,
                    benchmark: 0.0,
                })
                .collect(),
            holdings_summary: HoldingsSummary::default(),
            trades,
            heatmap: BTreeMap::new(),
            attribution: None,
        }
    }

    #[test]
    fn a_window_is_scored_from_the_equity_slice() {
        let report = report(
            vec![
                (d(2026, 1, 1), 100.0),
                (d(2026, 1, 2), 110.0),
                (d(2026, 1, 3), 120.0),
                (d(2026, 1, 4), 90.0),
                (d(2026, 1, 5), 95.0),
            ],
            vec![],
        );
        let score =
            score_window(&report, d(2026, 1, 2), d(2026, 1, 4), "total_return").expect("a score");
        // 窗内：90 / 110 − 1
        assert!((score.total_return - (90.0 / 110.0 - 1.0)).abs() < 1e-12);
        assert_eq!(score.days, 3);
        assert!((score.value - score.total_return).abs() < 1e-12);
    }

    #[test]
    fn a_window_without_two_points_cannot_be_scored() {
        let report = report(vec![(d(2026, 1, 1), 100.0)], vec![]);
        let err = score_window(&report, d(2026, 1, 1), d(2026, 1, 2), "total_return")
            .expect_err("it must fail");
        assert!(matches!(err, AppError::DataInsufficient(_)));
    }

    #[test]
    fn only_the_sells_inside_the_window_count_as_closed_trades() {
        use crate::services::backtest::types::TradeSide;
        let trades = vec![
            TradeRow {
                ts: d(2026, 1, 1),
                code: "600000".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 3),
                code: "600000".into(),
                side: TradeSide::Sell,
                price: 11.0,
                qty: 100,
                pnl: 100.0,
                commission: 1.0,
                exit_reason: "Signal".into(),
            },
            TradeRow {
                ts: d(2026, 1, 5),
                code: "600001".into(),
                side: TradeSide::Sell,
                price: 12.0,
                qty: 100,
                pnl: 0.0,
                commission: 1.0,
                exit_reason: "Signal".into(),
            },
        ];
        let report = report(
            vec![
                (d(2026, 1, 1), 100.0),
                (d(2026, 1, 2), 100.0),
                (d(2026, 1, 3), 100.0),
                (d(2026, 1, 4), 100.0),
                (d(2026, 1, 5), 100.0),
            ],
            trades,
        );
        let score =
            score_window(&report, d(2026, 1, 1), d(2026, 1, 4), "total_return").expect("a score");
        assert_eq!(score.trade_count, 1);
    }

    #[test]
    fn an_unknown_objective_is_refused_and_not_zeroed() {
        let err = objective_value("my_own_metric", &[0.01], 0.1, 0.1, 0.1, 0.0)
            .expect_err("it must fail");
        assert!(matches!(err, AppError::ValidationStrategyConfig(_)));
    }

    #[test]
    fn the_long_short_objective_is_refused_because_the_engine_is_long_only() {
        let reason = objective_refusal("long_short_ratio").expect("a refusal");
        assert!(reason.contains("纯多头"), "{reason}");
        // ★ 它**在**白名单里 —— 但算不出来，所以要**单独**拒。
        assert!(is_allowed_objective("long_short_ratio"));
    }

    #[test]
    fn the_median_ignores_the_non_finite_values() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[3.0, 1.0, f64::NAN]), 2.0);
        assert_eq!(median(&[]), 0.0);
    }

    #[test]
    fn the_insufficient_trade_combinations_sink_to_the_bottom_but_stay() {
        let mut combos = vec![
            summarize(params_of(1), vec![window(9.0, 2)]),
            summarize(params_of(2), vec![window(1.0, 100)]),
        ];
        rank(&mut combos);
        // 交易数不足的那组**还在**（不静默剔除），但排在后面。
        assert_eq!(combos.len(), 2);
        assert!(!combos[0].insufficient_trades);
        assert!(combos[1].insufficient_trades);
        assert_eq!(combos[0].params.get("window"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn the_plateau_judgement_looks_at_the_one_step_neighbourhood() {
        let grid: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::from([(
            "window".to_string(),
            vec![
                serde_json::json!(10),
                serde_json::json!(20),
                serde_json::json!(30),
            ],
        )]);
        // 一片都差不多好 → 高原。
        let flat = vec![
            summarize(params_of(10), vec![window(1.0, 100)]),
            summarize(params_of(20), vec![window(1.0, 100)]),
            summarize(params_of(30), vec![window(1.0, 100)]),
        ];
        assert_eq!(plateau_of(&params_of(20), &grid, &flat), "plateau");
        // 只有这一点好、邻域立刻塌掉 → 孤立峰（过拟合的形状）。
        let peaked = vec![
            summarize(params_of(10), vec![window(0.1, 100)]),
            summarize(params_of(20), vec![window(1.0, 100)]),
            summarize(params_of(30), vec![window(0.1, 100)]),
        ];
        assert_eq!(plateau_of(&params_of(20), &grid, &peaked), "isolated_peak");
    }

    #[test]
    fn a_non_positive_champion_has_no_plateau_verdict() {
        let grid: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::from([(
            "window".to_string(),
            vec![serde_json::json!(10), serde_json::json!(20)],
        )]);
        let scored = vec![
            summarize(params_of(10), vec![window(-1.0, 100)]),
            summarize(params_of(20), vec![window(-2.0, 100)]),
        ];
        // 冠军分 ≤ 0 → 衰减比例**算不出来** → 不许瞎报一个结论。
        assert_eq!(plateau_of(&params_of(10), &grid, &scored), "unknown");
    }

    #[test]
    fn the_parameter_drift_is_stable_when_the_folds_agree() {
        assert_eq!(
            parameter_drift(&["a=1".to_string(), "a=1".to_string()]),
            "stable"
        );
        assert_eq!(
            parameter_drift(&["a=1".to_string(), "b=2".to_string()]),
            "drifting"
        );
        assert_eq!(parameter_drift(&[]), "unknown");
    }

    #[test]
    fn the_summary_computes_the_robust_score_and_the_trade_total() {
        let combined = summarize(
            params_of(1),
            vec![window(1.0, 20), window(3.0, 20), window(-1.0, 20)],
        );
        // median = 1.0, worst = -1.0 → 0.6 × 1.0 + 0.4 × (−1.0) = 0.2
        assert!((combined.robust_score - 0.2).abs() < 1e-12);
        assert_eq!(combined.total_trades, 60);
        assert!(!combined.insufficient_trades);
    }

    #[test]
    fn the_degenerate_objectives_are_refused() {
        for name in DEGENERATE_OBJECTIVES {
            let reason = objective_refusal(name).expect("a refusal");
            assert!(reason.contains("退化目标"), "{name}: {reason}");
        }
        for name in ALLOWED_OBJECTIVES {
            // ★ 白名单里的目标**不一定**都算得出来 —— long_short_ratio
            //   需要做空，本引擎是**纯多头**，所以它被**单独**拒
            //   （UNSUPPORTED_OBJECTIVES）。
            if UNSUPPORTED_OBJECTIVES.contains(name) {
                assert!(
                    objective_refusal(name).is_some(),
                    "{name} should be refused as unsupported"
                );
                continue;
            }
            assert!(
                objective_refusal(name).is_none(),
                "{name} should be allowed"
            );
        }
    }

    #[test]
    fn an_unknown_objective_is_refused_with_the_white_list() {
        let reason = objective_refusal("my_own_metric").expect("a refusal");
        assert!(reason.contains("sharpe"));
    }

    #[test]
    fn the_robust_score_weighs_the_median_and_the_worst() {
        // [1, 2, 3, 4] -> median 2.5, worst 1 -> 0.6*2.5 + 0.4*1 = 1.9
        assert!((robust_score(&[1.0, 2.0, 3.0, 4.0]) - 1.9).abs() < 1e-12);
    }

    #[test]
    fn the_robust_score_punishes_a_single_bad_window() {
        // A combination that is great everywhere but catastrophic once.
        let good = robust_score(&[1.0, 1.0, 1.0, 1.0]);
        let risky = robust_score(&[1.0, 1.0, 1.0, -5.0]);
        assert!(risky < good);
    }

    #[test]
    fn the_robust_score_of_nothing_is_zero() {
        assert_eq!(robust_score(&[]), 0.0);
    }

    #[test]
    fn the_folds_do_not_overlap() {
        let folds = split_folds(d(2026, 1, 1), d(2026, 12, 31), 4);
        assert_eq!(folds.len(), 4);
        for pair in folds.windows(2) {
            assert!(
                pair[0].end < pair[1].start,
                "{:?} overlaps {:?}",
                pair[0],
                pair[1]
            );
        }
        // The last fold ends on the window's end.
        assert_eq!(folds[3].end, d(2026, 12, 31));
    }

    #[test]
    fn the_folds_cover_the_window() {
        let folds = split_folds(d(2026, 1, 1), d(2026, 12, 31), 4);
        assert_eq!(folds[0].start, d(2026, 1, 1));
        // Every day belongs to exactly one fold.
        let mut covered = 0usize;
        for fold in &folds {
            covered += (fold.end - fold.start).num_days() as usize + 1;
        }
        assert_eq!(covered, 365);
    }

    #[test]
    fn a_flat_neighbourhood_is_a_plateau() {
        // 4 neighbours, 3 of them flat -> 0.75 >= 0.6
        assert_eq!(plateau_kind(&[0.01, 0.02, 0.03, 0.9]), "plateau");
    }

    #[test]
    fn a_collapsed_neighbourhood_is_an_isolated_peak() {
        assert_eq!(plateau_kind(&[0.5, 0.6, 0.7, 0.8]), "isolated_peak");
    }

    #[test]
    fn the_convergence_is_unanimous_when_every_fold_agrees() {
        let winners = vec!["a=1".to_string(), "a=1".to_string(), "a=1".to_string()];
        assert_eq!(convergence_kind(&winners), "unanimous");
    }

    #[test]
    fn the_convergence_is_majority_or_scattered() {
        let majority = vec!["a=1".to_string(), "a=1".to_string(), "b=2".to_string()];
        assert_eq!(convergence_kind(&majority), "majority");
        let scattered = vec!["a=1".to_string(), "b=2".to_string(), "c=3".to_string()];
        assert_eq!(convergence_kind(&scattered), "scattered");
    }

    #[test]
    fn the_walk_forward_test_window_starts_after_the_training_window() {
        let folds = walk_forward_folds(
            d(2026, 1, 1),
            d(2027, 12, 31),
            DEFAULT_TRAIN_DAYS,
            DEFAULT_TEST_DAYS,
            DEFAULT_STEP_DAYS,
        )
        .expect("folds");
        assert!(!folds.is_empty());
        for fold in &folds {
            assert_eq!(fold.test_start, fold.train_end + chrono::Duration::days(1));
            assert!(fold.test_end >= fold.test_start);
        }
    }

    #[test]
    fn the_walk_forward_folds_do_not_overlap() {
        let folds = walk_forward_folds(
            d(2026, 1, 1),
            d(2028, 12, 31),
            DEFAULT_TRAIN_DAYS,
            DEFAULT_TEST_DAYS,
            DEFAULT_STEP_DAYS,
        )
        .expect("folds");
        // ★ 训练窗**本来就是滚动的**（train=252 天、step=63 天 ⇒ 相邻
        //   两折的训练窗大幅重叠）—— 那正是 walk-forward 的定义。
        //   **不许重叠的是测试窗**：样本外的折之间必须互相独立。
        for pair in folds.windows(2) {
            assert!(pair[0].test_end < pair[1].test_start);
        }
    }

    #[test]
    fn a_window_that_cannot_cover_one_fold_fails() {
        // 区间不足 → **直接失败**，不静默降折（方案 §8.10）。
        let err = walk_forward_folds(
            d(2026, 1, 1),
            d(2026, 2, 1),
            DEFAULT_TRAIN_DAYS,
            DEFAULT_TEST_DAYS,
            DEFAULT_STEP_DAYS,
        )
        .expect_err("it must fail");
        assert!(matches!(err, AppError::ValidationTooLarge(_)));
    }

    #[test]
    fn the_oos_return_compounds_the_included_folds() {
        assert!((compounded_oos(&[0.1, 0.1]) - 0.21).abs() < 1e-12);
        assert_eq!(compounded_oos(&[]), 0.0);
    }

    #[test]
    fn the_degradation_is_positive_when_the_out_of_sample_is_worse() {
        assert!(degradation(0.5, 0.1) > 0.0);
        assert!(degradation(0.1, 0.5) < 0.0);
        assert!((degradation(0.3, 0.3)).abs() < 1e-12);
    }

    #[test]
    fn the_grid_is_the_cartesian_product_and_bounded() {
        let grid = BTreeMap::from([
            (
                "window".to_string(),
                vec![serde_json::json!(10), serde_json::json!(20)],
            ),
            (
                "threshold".to_string(),
                vec![serde_json::json!(0.1), serde_json::json!(0.2)],
            ),
        ]);
        let combos = grid_combinations(&grid).expect("the grid");
        assert_eq!(combos.len(), 4);
        assert_eq!(combination_signature(&combos[0]), "threshold=0.1,window=10");
    }

    #[test]
    fn an_oversized_grid_is_refused() {
        let mut grid: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
        for i in 0..60 {
            grid.insert(
                format!("p{i}"),
                (0..40).map(|v| serde_json::json!(v)).collect(),
            );
        }
        let err = grid_combinations(&grid).expect_err("it must be refused");
        assert!(matches!(err, AppError::ValidationTooLarge(_)));
    }
}
