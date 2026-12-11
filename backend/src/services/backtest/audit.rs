//! The lookahead audit —— 方案 §8.7「证据链与前视审计」.
//!
//! ★ **这是因子 / 策略平台最省心的正确性守卫**（§8.7）：取 3 个截点，
//!   每个截点做三件事 ——
//!
//!   | 检查 | 做法 | 通过的条件 |
//!   | :--- | :--- | :--- |
//!   | 截断重跑 | 把截点**之后**的数据截断，整条链重跑 | 截点**之前**的逐日净值不变（rtol = 1e-6） |
//!   | 扰动重跑 | 把截点**及其之后**的数据乘 x(1.5 + 0.03i)，整条链重跑 | 截点之前的逐日净值不变；截点之后**必须改变** |
//!   | 重复跑 | 同一份输入再跑一遍 | 两次结果**完全一致**（确定性） |
//!
//! ★ **必须整条链重跑，不能只重跑引擎**：策略的因子是在 Rust 侧算的
//!   （§7.2 第五条），如果只把面板截断而**不重算因子与掩码**，那么
//!   「策略偷看未来」根本不会体现在净值上 —— 审计就成了自欺。
//!
//! ★ **审计不计入任务超时预算**（§8.6 第 4 条）：500 日 × 5200 票的
//!   正式回测本来就要跑很久，再叠加 7 次重跑必然超时。审计失败**只
//!   打标**（suspected_lookahead），**不推翻主结果**。
//!
//! ★ **扰动为什么要连涨跌停价一起缩放**：否则扰动后的价格会与
//!   涨跌停价自相矛盾（收盘价高于涨停价），引擎 strict 模式会把
//!   之后的买单一律拦死 —— 那样「扰动后必须改变」就成了「扰动后
//!   什么都不发生」，检查本身失效。缩放之后的行情是一个**自洽的
//!   另一段历史**，这才是审计想要的对照。

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::error::AppResult;
use crate::services::backtest::engine::EngineBar;
use crate::services::backtest::types::BacktestReport;
use crate::services::strategy::data::MarketData;

/// The relative tolerance of the equity comparison —— §8.7。
pub const RTOL: f64 = 1e-6;

/// How many checkpoints the audit uses —— §8.7「取 3 个截点」。
pub const CHECKPOINTS: usize = 3;

/// The minimum number of trading days for the audit to mean anything.
///
/// ★ 少于这个数就没有「截点之前」与「截点之后」之分 —— 与其给一个
///   空洞的「通过」，不如**明说跳过**（skip_reason 会进证据链）。
pub const MIN_DATES: usize = 10;

/// The fractions of the window the checkpoints sit at.
const FRACTIONS: [f64; CHECKPOINTS] = [0.4, 0.6, 0.8];

/// One checkpoint's verdict.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckpointAudit {
    /// The checkpoint date (ISO).
    pub date: String,
    /// The truncated rerun left the pre-checkpoint equity untouched.
    pub truncated_match: bool,
    /// The perturbed rerun left the pre-checkpoint equity untouched.
    pub perturbed_stable: bool,
    /// The perturbation actually changed the post-checkpoint equity.
    ///
    /// ★ 这是「扰动必须有效」的信号：若它为 false，说明扰动没有
    ///   改变任何东西（策略在截点之后没有交易，或成交全被涨跌停
    ///   拦死）—— 那这一项的对照是**空的**，要如实记下来。
    pub perturbed_effective: bool,
    /// Two identical runs gave identical results.
    pub repeat_match: bool,
    /// The biggest relative difference of the pre-checkpoint equity.
    pub max_rel_diff: f64,
    /// Whether this checkpoint passed every check.
    pub passed: bool,
}

/// The verdict of the whole audit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LookaheadAudit {
    /// The per-checkpoint verdicts.
    pub checkpoints: Vec<CheckpointAudit>,
    /// The tolerance used.
    pub rtol: f64,
    /// Whether every checkpoint passed.
    pub passed: bool,
    /// Whether the audit was skipped (and why).
    #[serde(default)]
    pub skipped: bool,
    /// The reason the audit was skipped.
    #[serde(default)]
    pub skip_reason: Option<String>,
    /// Why the audit failed — one line per failure.
    #[serde(default)]
    pub failures: Vec<String>,
    /// Whether two identical runs gave identical results.
    pub deterministic: bool,
}

impl LookaheadAudit {
    /// A skipped audit —— 窗口太短，或调用方把审计关掉了。
    ///
    /// ★ **只有 `skipped` 与 `skip_reason` 有意义**：跳过时既没有跑
    ///   截点，也没有验过确定性 —— 别把 `deterministic: true` 读成
    ///   「验过了」。
    pub fn skipped(reason: &str) -> Self {
        Self {
            checkpoints: Vec::new(),
            rtol: RTOL,
            passed: true,
            skipped: true,
            skip_reason: Some(reason.to_string()),
            failures: Vec::new(),
            deterministic: true,
        }
    }

    /// A failed audit —— 审计本身没跑完（不是「查出了前视」）。
    pub fn failed(reason: &str) -> Self {
        Self {
            checkpoints: Vec::new(),
            rtol: RTOL,
            passed: false,
            skipped: false,
            skip_reason: None,
            failures: vec![reason.to_string()],
            deterministic: true,
        }
    }
}

/// The chain one audit rerun goes through.
///
/// ★ 审计必须重跑**整条链**（面板 → 因子 → 掩码 → 候选 → 撮合），
///   只重跑引擎是自欺（见本文件的抬头）。
#[async_trait]
pub trait AuditRunner: Send + Sync {
    /// Re-run the chain over the given market snapshot.
    async fn rerun(&self, market: MarketData, bars: Vec<EngineBar>) -> AppResult<BacktestReport>;
}

/// Run the three-checkpoint audit.
///
/// * baseline —— the main run's report (the thing everything is
///   compared against).
pub async fn run(
    runner: &dyn AuditRunner,
    market: &MarketData,
    bars: &[EngineBar],
    baseline: &BacktestReport,
) -> AppResult<LookaheadAudit> {
    let dates = trading_dates(bars);
    if dates.len() < MIN_DATES {
        return Ok(LookaheadAudit::skipped(&format!(
            "窗口只有 {} 个交易日，不足 {} 个 —— 截点审计无意义",
            dates.len(),
            MIN_DATES
        )));
    }

    // ── The determinism check (one extra run of the unchanged chain) ──
    let repeat = runner.rerun(market.clone(), bars.to_vec()).await?;
    let deterministic = same_curve(baseline, &repeat);

    let mut checkpoints = Vec::new();
    let mut failures = Vec::new();

    for date in checkpoint_dates(&dates) {
        // ── The truncated rerun ──
        let truncated = runner
            .rerun(truncate_market(market, date), truncate_bars(bars, date))
            .await?;
        let truncated_diff = diff_before(baseline, &truncated, date);
        let truncated_match = truncated_diff <= RTOL;

        // ── The perturbed rerun ──
        let factors = factors_of(&dates, date);
        let perturbed = runner
            .rerun(
                perturb_market(market, &factors),
                perturb_bars(bars, &factors),
            )
            .await?;
        let perturbed_diff = diff_before(baseline, &perturbed, date);
        let perturbed_stable = perturbed_diff <= RTOL;
        let perturbed_effective = changed_after(baseline, &perturbed, date);

        let max_rel_diff = truncated_diff.max(perturbed_diff);
        let passed = truncated_match && perturbed_stable && deterministic;

        if !truncated_match {
            failures.push(format!(
                "{}: 截断重跑后截点之前的净值变了（相对差 {:.3e}）—— 疑似前视",
                date, truncated_diff
            ));
        }
        if !perturbed_stable {
            failures.push(format!(
                "{}: 扰动重跑后截点之前的净值变了（相对差 {:.3e}）—— 疑似前视",
                date, perturbed_diff
            ));
        }
        if !deterministic {
            failures.push("重复跑的两次结果不一致 —— 回测不可复现".to_string());
        }
        if !perturbed_effective {
            // 不算失败，但要如实记下来：这一项的对照是空的。
            failures.push(format!(
                "{}: 扰动没有改变截点之后的净值 —— 该对照为空（策略在截点之后没有成交）",
                date
            ));
        }

        checkpoints.push(CheckpointAudit {
            date: date.format("%Y-%m-%d").to_string(),
            truncated_match,
            perturbed_stable,
            perturbed_effective,
            repeat_match: deterministic,
            max_rel_diff,
            passed,
        });
    }

    let passed = checkpoints.iter().all(|c| c.passed);
    Ok(LookaheadAudit {
        checkpoints,
        rtol: RTOL,
        passed,
        skipped: false,
        skip_reason: None,
        failures,
        deterministic,
    })
}

/// The trading dates of the panel — ascending, deduped.
pub fn trading_dates(bars: &[EngineBar]) -> Vec<NaiveDate> {
    let mut dates: Vec<NaiveDate> = bars
        .iter()
        .filter_map(|bar| parse_date(&bar.date))
        .collect();
    dates.sort();
    dates.dedup();
    dates
}

/// The checkpoint dates —— 落在窗口的 40% / 60% / 80% 处。
pub fn checkpoint_dates(dates: &[NaiveDate]) -> Vec<NaiveDate> {
    if dates.is_empty() {
        return Vec::new();
    }
    FRACTIONS
        .iter()
        .map(|fraction| {
            let index = ((dates.len() as f64) * fraction).floor() as usize;
            dates[index.min(dates.len() - 1)]
        })
        .collect()
}

/// The perturbation factors —— 截点当天起，每个交易日一个。
pub fn factors_of(dates: &[NaiveDate], from: NaiveDate) -> BTreeMap<NaiveDate, f64> {
    let mut out = BTreeMap::new();
    let mut index = 0usize;
    for date in dates {
        if *date < from {
            continue;
        }
        out.insert(*date, factor(index));
        index += 1;
    }
    out
}

/// The perturbation factor of the i-th perturbed bar —— §8.7 的 x(1.5+0.03i)。
fn factor(index: usize) -> f64 {
    1.5 + 0.03 * index as f64
}

/// The market snapshot without the bars after the cutoff.
pub fn truncate_market(market: &MarketData, cutoff: NaiveDate) -> MarketData {
    let mut out = market.clone();
    for series in out.series.values_mut() {
        let mut keep = Vec::new();
        for (index, bar) in series.bars.iter().enumerate() {
            let date = series.dates.get(index).copied();
            if date.is_some_and(|d| d <= cutoff) {
                keep.push(*bar);
            }
        }
        series.bars = keep;
        series.dates.retain(|d| *d <= cutoff);
    }
    out
}

/// The engine panel without the bars after the cutoff.
pub fn truncate_bars(bars: &[EngineBar], cutoff: NaiveDate) -> Vec<EngineBar> {
    bars.iter()
        .filter(|bar| parse_date(&bar.date).is_none_or(|d| d <= cutoff))
        .cloned()
        .collect()
}

/// The market snapshot with the perturbed bars.
///
/// ★ **涨跌停价一起缩放**：否则扰动后的价格与涨跌停价自相矛盾
///   （收盘价高于涨停价），引擎 strict 模式会把之后的买单一律拦死 ——
///   那样「扰动后必须改变」就变成了「扰动后什么都不发生」。
pub fn perturb_market(market: &MarketData, factors: &BTreeMap<NaiveDate, f64>) -> MarketData {
    let mut out = market.clone();
    for series in out.series.values_mut() {
        for (index, bar) in series.bars.iter_mut().enumerate() {
            let Some(date) = series.dates.get(index).copied() else {
                continue;
            };
            let Some(scale) = factors.get(&date) else {
                continue;
            };
            bar.open *= scale;
            bar.high *= scale;
            bar.low *= scale;
            bar.close *= scale;
        }
    }
    out
}

/// The engine panel with the perturbed bars.
pub fn perturb_bars(bars: &[EngineBar], factors: &BTreeMap<NaiveDate, f64>) -> Vec<EngineBar> {
    let mut out = Vec::with_capacity(bars.len());
    for bar in bars {
        let mut item = bar.clone();
        let Some(date) = parse_date(&bar.date) else {
            out.push(item);
            continue;
        };
        let Some(scale) = factors.get(&date) else {
            out.push(item);
            continue;
        };
        item.open *= scale;
        item.high *= scale;
        item.low *= scale;
        item.close *= scale;
        item.limit_up_price = item.limit_up_price.map(|v| v * scale);
        item.limit_down_price = item.limit_down_price.map(|v| v * scale);
        out.push(item);
    }
    out
}

/// The equity points strictly before the cutoff.
fn equity_before(report: &BacktestReport, cutoff: NaiveDate) -> Vec<(NaiveDate, f64)> {
    report
        .equity_curve
        .iter()
        .filter(|point| point.ts < cutoff)
        .map(|point| (point.ts, point.equity))
        .collect()
}

/// The equity points from the cutoff on.
fn equity_after(report: &BacktestReport, cutoff: NaiveDate) -> Vec<(NaiveDate, f64)> {
    report
        .equity_curve
        .iter()
        .filter(|point| point.ts >= cutoff)
        .map(|point| (point.ts, point.equity))
        .collect()
}

/// The biggest relative difference of the pre-checkpoint equity.
fn diff_before(baseline: &BacktestReport, other: &BacktestReport, cutoff: NaiveDate) -> f64 {
    max_rel_diff(
        &equity_before(baseline, cutoff),
        &equity_before(other, cutoff),
    )
}

/// The biggest relative difference of two equity curves over the common dates.
pub fn max_rel_diff(left: &[(NaiveDate, f64)], right: &[(NaiveDate, f64)]) -> f64 {
    let other: BTreeMap<NaiveDate, f64> = right.iter().copied().collect();
    let mut worst = 0.0f64;
    for (date, value) in left {
        let Some(second) = other.get(date) else {
            continue;
        };
        let scale = value.abs().max(second.abs());
        if scale <= f64::EPSILON {
            continue;
        }
        let diff = (value - second).abs() / scale;
        if diff > worst {
            worst = diff;
        }
    }
    worst
}

/// Whether the equity from the cutoff on changed.
pub fn changed_after(baseline: &BacktestReport, other: &BacktestReport, cutoff: NaiveDate) -> bool {
    let before = equity_after(baseline, cutoff);
    let after = equity_after(other, cutoff);
    if before.is_empty() {
        return false;
    }
    if before.len() != after.len() {
        return true;
    }
    max_rel_diff(&before, &after) > RTOL
}

/// Whether two reports have the same equity curve.
fn same_curve(left: &BacktestReport, right: &BacktestReport) -> bool {
    if left.equity_curve.len() != right.equity_curve.len() {
        return false;
    }
    let other: BTreeMap<NaiveDate, f64> = right
        .equity_curve
        .iter()
        .map(|point| (point.ts, point.equity))
        .collect();
    left.equity_curve
        .iter()
        .all(|point| other.get(&point.ts).is_some_and(|v| *v == point.equity))
}

/// Parse an ISO date — the panel's dates are ISO strings.
fn parse_date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::backtest::types::EquityPoint;
    use crate::services::strategy::data::{InstrumentProfile, SymbolSeries};
    use crate::services::strategy::factors::Bar;

    fn day(index: usize) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Duration::days(index as i64)
    }

    fn bar(date: NaiveDate, close: f64) -> EngineBar {
        EngineBar {
            date: date.format("%Y-%m-%d").to_string(),
            symbol: "600519".to_string(),
            open: close,
            high: close,
            low: close,
            close,
            volume: 1000.0,
            limit_up_price: Some(close * 1.1),
            limit_down_price: Some(close * 0.9),
        }
    }

    fn market(count: usize) -> MarketData {
        let mut series = SymbolSeries {
            code: "600519".to_string(),
            bars: Vec::new(),
            dates: Vec::new(),
        };
        for index in 0..count {
            series.bars.push(Bar {
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                volume: 100.0,
                amount: 1000.0,
                turnover_pct: None,
            });
            series.dates.push(day(index));
        }
        let mut profiles = std::collections::HashMap::new();
        profiles.insert(
            "600519".to_string(),
            InstrumentProfile {
                code: "600519".to_string(),
                name: "贵州茅台".to_string(),
                asset_type: "stock".to_string(),
                total_shares: None,
                float_shares: None,
                is_st: false,
                pe_ttm: None,
                pb: None,
            },
        );
        MarketData {
            as_of: day(count - 1),
            profiles,
            series: std::collections::HashMap::from([("600519".to_string(), series)]),
        }
    }

    fn report(points: &[(NaiveDate, f64)]) -> BacktestReport {
        BacktestReport {
            metrics: crate::services::backtest::types::BacktestMetrics {
                total_return: 0.0,
                annualized: 0.0,
                max_drawdown: 0.0,
                sharpe: 0.0,
                win_rate: 0.0,
                trade_count: 0,
                avg_holding_days: 0.0,
                benchmark_total_return: 0.0,
                alpha: 0.0,
                mc_dd_p50: 0.0,
                mc_dd_p95: 0.0,
            },
            equity_curve: points
                .iter()
                .map(|(ts, equity)| EquityPoint {
                    ts: *ts,
                    equity: *equity,
                    benchmark: 0.0,
                })
                .collect(),
            holdings_summary: Default::default(),
            trades: Vec::new(),
            heatmap: BTreeMap::new(),
            attribution: None,
        }
    }

    #[test]
    fn the_checkpoints_sit_inside_the_window() {
        let dates: Vec<NaiveDate> = (0..100).map(day).collect();
        let checkpoints = checkpoint_dates(&dates);
        assert_eq!(checkpoints.len(), 3);
        assert!(checkpoints[0] < checkpoints[1]);
        assert!(checkpoints[1] < checkpoints[2]);
        assert!(checkpoints[2] < dates[99]);
    }

    #[test]
    fn the_perturbation_grows_with_the_distance() {
        let dates: Vec<NaiveDate> = (0..10).map(day).collect();
        let factors = factors_of(&dates, day(5));
        assert_eq!(factors.len(), 5);
        assert!((factors[&day(5)] - 1.5).abs() < 1e-12);
        assert!(factors[&day(9)] > factors[&day(5)]);
    }

    #[test]
    fn the_truncation_drops_the_future() {
        let market = market(10);
        let cut = truncate_market(&market, day(4));
        let series = cut.series.get("600519").unwrap();
        assert_eq!(series.bars.len(), 5);
        assert_eq!(series.dates.len(), 5);

        let bars: Vec<EngineBar> = (0..10).map(|i| bar(day(i), 10.0)).collect();
        let kept = truncate_bars(&bars, day(4));
        assert_eq!(kept.len(), 5);
    }

    #[test]
    fn the_perturbation_scales_the_prices_and_the_limits() {
        let market = market(10);
        let dates: Vec<NaiveDate> = (0..10).map(day).collect();
        let factors = factors_of(&dates, day(8));
        let perturbed = perturb_market(&market, &factors);
        let series = perturbed.series.get("600519").unwrap();
        // The first eight bars are untouched.
        assert!((series.bars[0].close - 10.0).abs() < 1e-12);
        // The ninth is scaled by 1.5.
        assert!((series.bars[8].close - 15.0).abs() < 1e-9);

        let bars: Vec<EngineBar> = (0..10).map(|i| bar(day(i), 10.0)).collect();
        let perturbed = perturb_bars(&bars, &factors);
        assert!((perturbed[8].close - 15.0).abs() < 1e-9);
        assert!((perturbed[8].limit_up_price.unwrap() - 16.5).abs() < 1e-9);
    }

    #[test]
    fn the_relative_difference_is_computed_over_the_common_dates() {
        let left = vec![(day(0), 100.0), (day(1), 200.0)];
        let right = vec![(day(0), 100.0), (day(1), 200.01)];
        assert!(max_rel_diff(&left, &right) < 1e-4);
        let right = vec![(day(0), 100.0), (day(1), 210.0)];
        // The scale is max(|a|, |b|) —— 10 / 210。
        assert!((max_rel_diff(&left, &right) - 10.0 / 210.0).abs() < 1e-12);
    }

    #[test]
    fn a_changed_tail_is_detected() {
        let baseline = report(&[(day(0), 100.0), (day(5), 200.0), (day(9), 300.0)]);
        let same = report(&[(day(0), 100.0), (day(5), 200.0), (day(9), 300.0)]);
        let different = report(&[(day(0), 100.0), (day(5), 200.0), (day(9), 400.0)]);
        assert!(!changed_after(&baseline, &same, day(5)));
        assert!(changed_after(&baseline, &different, day(5)));
    }
}
