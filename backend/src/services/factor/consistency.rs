//! 跨宿主一致性抽样校验（方案 §7.2 第五条 / §12.1 的 M4 验收项）。
//!
//! ★ 这一层存在的理由：Rust 侧的 polars crate 与 Python 侧的 polars
//!   包是**两个独立的实现**。rolling 的边界、rolling_std 的 ddof、
//!   rank 的并列处理、rolling_quantile 的插值、shift 的边界都可能
//!   不同。同一策略在选股与回测里看到不同的因子值，正是本方案最想
//!   消灭的那类「同源不同值」。
//!
//! **怎么测**：
//!
//! 1. Rust 侧用**生产路径**算出探针列 —— services::expr::compile 编译
//!    + materialize::materialize_compiled 物化（group_by(symbol).agg
//!    + explode）。这保证测的是真在跑的那条路，不是另写一份。
//! 2. 同一批输入交给 Python 侧，由它按**同一份算子定义**重算。
//! 3. 逐元素比对，容差 1e-9。**null 与非 null 不相等** —— 这正是
//!    rolling 边界最容易错的地方。
//!
//! ★ **算子词表是封闭的**（易差算子清单见 §12.1）。不给 Python 侧发
//!   任意公式：发公式等于把解析器也发过去，两侧就「按构造一致」而不是
//!   「按测量一致」，测不出任何东西。
//!
//! ★ **样本是确定性夹具**，不是活行情：发布闸门要可复现、可审阅、
//!   不依赖数据库。夹具刻意带上**并列值**（截面 rank 的并列处理）、
//!   **量级差 100 倍的标的**（跨票窗口泄漏一眼可见）与**预热边界**。

use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::adapters::strategy_runtime::{ProbeOp, ProbeRequest, ProbeSpec, StrategyRuntime};
use crate::error::{AppError, AppResult};
use crate::services::expr;

use super::materialize::materialize_compiled;
use super::panel::{Panel, PanelRow};

/// 跨宿主比对的容差（§7.2 第五条）。
pub const TOLERANCE: f64 = 1e-9;

/// 一个探针算子的定义 —— **同一份定义喂给两个宿主**。
///
/// op 的名字两边一致：Rust 侧把它翻译成表达式文本，Python 侧把它
/// 翻译成 polars 表达式。翻译的**结果**必须一致，这正是要测的东西。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeCase {
    /// 探针列的名字。
    pub id: &'static str,
    /// 算子名。
    pub op: &'static str,
    /// 输入列。
    pub column: &'static str,
    /// 窗口长度（滚动类算子）。
    pub window: Option<usize>,
    /// 分位点（rolling_quantile）。
    pub quantile: Option<f64>,
    /// 位移（shift）。
    pub period: Option<i64>,
}

impl ProbeCase {
    /// Rust 侧的表达式文本 —— 走生产编译器的那个。
    pub fn rust_expression(&self) -> String {
        let window = self.window.unwrap_or_default();
        match self.op {
            "rolling_mean" => format!("rolling_mean({}, {window})", self.column),
            "rolling_std" => format!("rolling_std({}, {window})", self.column),
            "rolling_sum" => format!("rolling_sum({}, {window})", self.column),
            "rolling_quantile" => format!(
                "rolling_quantile({}, {window}, {})",
                self.column,
                self.quantile.unwrap_or(0.5)
            ),
            "shift" => format!("shift({}, {})", self.column, self.period.unwrap_or(0)),
            "cs_rank" => format!("cs_rank({})", self.column),
            "cs_zscore" => format!("cs_zscore({})", self.column),
            other => panic!("未知的探针算子: {other}"),
        }
    }

    /// 交给 Python 侧的线上格式。
    pub fn to_spec(&self) -> ProbeSpec {
        ProbeSpec {
            id: self.id.to_string(),
            op: self.op.to_string(),
            column: self.column.to_string(),
            window: self.window,
            quantile: self.quantile,
            period: self.period,
        }
    }
}

/// 探针清单 —— 覆盖 §12.1 点名的五个易差算子，外加两个同类算子。
pub fn probe_cases() -> Vec<ProbeCase> {
    vec![
        ProbeCase {
            id: "rolling_mean",
            op: "rolling_mean",
            column: "close",
            window: Some(20),
            quantile: None,
            period: None,
        },
        ProbeCase {
            id: "rolling_std",
            op: "rolling_std",
            column: "close",
            window: Some(20),
            quantile: None,
            period: None,
        },
        ProbeCase {
            id: "rolling_sum",
            op: "rolling_sum",
            column: "volume",
            window: Some(20),
            quantile: None,
            period: None,
        },
        ProbeCase {
            id: "rolling_quantile",
            op: "rolling_quantile",
            column: "close",
            window: Some(20),
            quantile: Some(0.5),
            period: None,
        },
        ProbeCase {
            id: "shift",
            op: "shift",
            column: "close",
            window: None,
            quantile: None,
            period: Some(1),
        },
        ProbeCase {
            id: "cs_rank",
            op: "cs_rank",
            column: "close",
            window: None,
            quantile: None,
            period: None,
        },
        ProbeCase {
            id: "cs_zscore",
            op: "cs_zscore",
            column: "close",
            window: None,
            quantile: None,
            period: None,
        },
    ]
}

/// 一个探针的比对结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct CaseReport {
    /// 探针列的名字。
    pub id: String,
    /// 算子名。
    pub op: String,
    /// 两个宿主是否一致。
    pub ok: bool,
    /// 不一致的元素个数。
    pub mismatches: usize,
    /// 最大的绝对偏差（一致时为 0）。
    pub max_abs_diff: f64,
    /// 第一个不一致的元素 —— 诊断用。
    pub first_mismatch: Option<Mismatch>,
}

/// 一处不一致。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Mismatch {
    /// 行号。
    pub row: usize,
    /// Rust 侧的值。
    pub rust: Option<f64>,
    /// Python 侧的值。
    pub python: Option<f64>,
}

/// 抽样校验的总结论。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ConsistencyReport {
    /// 两个宿主是否一致。
    pub ok: bool,
    /// 用的容差。
    pub tolerance: f64,
    /// 逐个算子的结果。
    pub cases: Vec<CaseReport>,
    /// Rust 侧的 polars 版本。
    pub rust_polars_version: String,
    /// Python 侧的 polars 版本。
    pub python_polars_version: String,
    /// 样本的行数。
    pub rows: usize,
    /// 覆盖边界 —— 必须写清楚「测了什么、没测什么」。
    pub limitations: Vec<String>,
}

impl ConsistencyReport {
    /// 一句话结论。
    pub fn detail(&self) -> String {
        if self.ok {
            return format!(
                "{} 个探针在 {} 个样本行上逐元素一致（容差 {:e}）",
                self.cases.len(),
                self.rows,
                self.tolerance
            );
        }
        let failed: Vec<String> = self
            .cases
            .iter()
            .filter(|c| !c.ok)
            .map(|c| {
                format!(
                    "{}（{} 处不一致，最大偏差 {:e}）",
                    c.id, c.mismatches, c.max_abs_diff
                )
            })
            .collect();
        format!("跨宿主不一致: {}", failed.join(", "))
    }
}

/// 确定性夹具 —— 发布闸门的样本。
///
/// 三只票的价量差 100 倍（跨票窗口泄漏一眼可见）、40 个交易日（够
/// 20 日窗口预热）、两处**并列值**（截面 rank 的并列处理）。
pub fn fixture_rows() -> Vec<PanelRow> {
    const SYMBOLS: [(&str, f64); 3] = [("AAA", 10.0), ("BBB", 100.0), ("CCC", 1000.0)];
    const DAYS: usize = 40;

    let mut rows: Vec<PanelRow> = Vec::with_capacity(SYMBOLS.len() * DAYS);
    // 一个固定种子的 LCG —— 夹具必须逐次可复现。
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    for (code, base) in SYMBOLS {
        for day in 0..DAYS {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = ((state >> 33) as f64) / (u32::MAX as f64);
            let close = base * (1.0 + noise * 0.2 - 0.1);
            let date =
                NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(day as i64);
            rows.push(PanelRow {
                code: code.to_string(),
                trade_date: date,
                open: Some(close * 0.995),
                high: Some(close * 1.01),
                low: Some(close * 0.99),
                close: Some(close),
                volume: Some(base * (1.0 + noise * 50.0)),
                amount: Some(close * base * (1.0 + noise * 50.0)),
                prev_close: Some(close * (1.0 - noise * 0.02)),
                change_pct: Some(noise * 4.0 - 2.0),
                turnover_pct: Some(1.0 + noise),
                limit_up: Some(false),
                consecutive_limit_ups: Some(0),
                pe_ttm: Some(20.0 + noise * 5.0),
                pb: Some(2.0),
                total_shares: Some(1e9),
                float_shares: Some(8e8),
            });
        }
    }

    // 并列值：第 10 个交易日三只票同价，第 25 个交易日两只票同价。
    // 截面的 rank 对并列的处理（average）是最容易漂的一处。
    let day = 10usize;
    let anchor = rows[day].close;
    for symbol in 1..SYMBOLS.len() {
        rows[symbol * DAYS + day].close = anchor;
    }
    let day = 25usize;
    let anchor = rows[day].close;
    rows[2 * DAYS + day].close = anchor;

    rows
}

/// 跑一次抽样校验。
///
/// ★ 运行时不可用 / 超时 → 502 upstream.strategy_runtime（**不降级**）。
///   「跑不了」与「跑出来不一致」是两回事：前者是故障，后者是结论。
pub async fn run(runtime: &dyn StrategyRuntime) -> AppResult<ConsistencyReport> {
    let cases = probe_cases();
    let rows = fixture_rows();
    let panel = Panel::from_rows(&rows, BTreeMap::new())?;

    // --- Rust 侧：用生产路径算 -------------------------------------------
    let ctx = super::compile_context(false);
    let mut rust_columns: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    for case in &cases {
        let outcome = expr::compile(&case.rust_expression(), &ctx);
        let Some(compiled) = outcome.compiled else {
            let detail = outcome
                .errors
                .iter()
                .map(|e| e.message.clone())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(AppError::Internal(format!(
                "探针 {} 的表达式编译失败: {detail}",
                case.id
            )));
        };
        let df = materialize_compiled(&panel, &compiled, case.id)
            .map_err(|e| AppError::Internal(format!("materialize probe {}: {e}", case.id)))?;
        let values: Vec<Option<f64>> = df
            .column(case.id)
            .map_err(|e| AppError::Internal(format!("探针列缺失: {e}")))?
            .f64()
            .map_err(|e| AppError::Internal(format!("探针列不是 f64: {e}")))?
            .into_iter()
            .collect();
        rust_columns.insert(case.id.to_string(), values);
    }

    // --- Python 侧：同一批输入重算 ---------------------------------------
    let request = ProbeRequest {
        op: ProbeOp::Consistency,
        symbols: rows.iter().map(|r| r.code.clone()).collect(),
        // The date is only a **grouping key** on the Python side (the
        // cross-sectional probes group by it) — an ordinal is enough.
        dates: rows.iter().map(|r| epoch_day(r.trade_date)).collect(),
        columns: BTreeMap::from([
            (
                "close".to_string(),
                rows.iter().map(|r| r.close).collect::<Vec<_>>(),
            ),
            (
                "volume".to_string(),
                rows.iter().map(|r| r.volume).collect::<Vec<_>>(),
            ),
        ]),
        probes: cases.iter().map(|c| c.to_spec()).collect(),
    };
    let outcome = runtime.probe(&request).await?;

    // --- 逐元素比对 -------------------------------------------------------
    let mut reports = Vec::with_capacity(cases.len());
    let mut all_ok = true;
    for case in &cases {
        let rust = rust_columns.get(case.id).cloned().unwrap_or_default();
        let python = outcome.columns.get(case.id).cloned().unwrap_or_default();
        let report = compare(case, &rust, &python);
        all_ok &= report.ok;
        reports.push(report);
    }

    Ok(ConsistencyReport {
        ok: all_ok,
        tolerance: TOLERANCE,
        cases: reports,
        rust_polars_version: polars::VERSION.to_string(),
        python_polars_version: outcome.polars_version.clone(),
        rows: rows.len(),
        limitations: vec![
            "本轮的比对覆盖**算子层**（滚动 / 截面 / 位移）：两边用同一批输入、同一份算子定义各自求值后逐元素比对。策略自己写的派生列（shift().over 等）不在本轮覆盖范围内".to_string(),
            "样本是确定性夹具而不是活行情：发布闸门要可复现、可审阅、不依赖数据库。要在真实面板上复跑，用同一份探针定义即可".to_string(),
        ],
    })
}

/// The date as a day ordinal — a grouping key, not a timestamp.
fn epoch_day(date: NaiveDate) -> i64 {
    date.signed_duration_since(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
        .num_days()
}

/// 两个宿主的逐元素比对。
fn compare(case: &ProbeCase, rust: &[Option<f64>], python: &[Option<f64>]) -> CaseReport {
    let mut mismatches = 0usize;
    let mut max_abs_diff = 0.0f64;
    let mut first_mismatch = None;

    if rust.len() != python.len() {
        return CaseReport {
            id: case.id.to_string(),
            op: case.op.to_string(),
            ok: false,
            mismatches: 1,
            max_abs_diff: f64::INFINITY,
            first_mismatch: Some(Mismatch {
                row: 0,
                rust: None,
                python: None,
            }),
        };
    }

    for (index, (left, right)) in rust.iter().zip(python.iter()).enumerate() {
        // null 与非 null **不相等** —— rolling 边界最容易错在这里。
        //
        // ★ NaN 与 null 都表示「**未定义**」，视为相等：
        //   零方差的截面组的 z 分在两个宿主上分别是 NaN（Rust）与
        //   null（Python），说的是同一件事 —— 这个 z 分没有定义。
        //   「未定义」与「有值」仍然是不相等的。
        let left = normalize(*left);
        let right = normalize(*right);
        let diff = match (left, right) {
            (None, None) => 0.0,
            (Some(a), Some(b)) => (a - b).abs(),
            _ => f64::INFINITY,
        };
        if diff > TOLERANCE {
            mismatches += 1;
            if diff.is_finite() && diff > max_abs_diff {
                max_abs_diff = diff;
            }
            if first_mismatch.is_none() {
                first_mismatch = Some(Mismatch {
                    row: index,
                    rust: left,
                    python: right,
                });
            }
        }
    }

    CaseReport {
        id: case.id.to_string(),
        op: case.op.to_string(),
        ok: mismatches == 0,
        mismatches,
        max_abs_diff,
        first_mismatch,
    }
}

/// 未定义的归一 —— NaN 与 null 都是「没有值」。
fn normalize(value: Option<f64>) -> Option<f64> {
    match value {
        Some(v) if !v.is_finite() => None,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_covers_the_five_dangerous_operators() {
        let ops: Vec<&str> = probe_cases().iter().map(|c| c.op).collect();
        for expected in [
            "rolling_mean",
            "rolling_std",
            "rolling_quantile",
            "shift",
            "cs_rank",
        ] {
            assert!(ops.contains(&expected), "探针清单缺 {expected}");
        }
    }

    #[test]
    fn every_probe_expression_compiles() {
        let ctx = super::super::compile_context(false);
        for case in probe_cases() {
            let outcome = expr::compile(&case.rust_expression(), &ctx);
            assert!(outcome.ok(), "{} 编译失败: {:?}", case.id, outcome.errors);
        }
    }

    #[test]
    fn the_fixture_is_deterministic_and_covers_the_edges() {
        let a = fixture_rows();
        let b = fixture_rows();
        assert_eq!(a.len(), b.len());
        for (left, right) in a.iter().zip(b.iter()) {
            assert_eq!(left.code, right.code);
            assert_eq!(left.close, right.close);
        }
        // 三只票的价量量级差 100 倍 —— 跨票窗口泄漏一眼可见。
        let aaa = a[0].close.unwrap();
        let ccc = a[80].close.unwrap();
        assert!(ccc / aaa > 50.0);
        // 至少一处并列值（截面 rank 的并列处理）。
        let day10 = [a[10].close, a[50].close, a[90].close];
        assert!(day10.iter().all(|v| *v == day10[0]));
    }

    #[test]
    fn a_null_is_never_equal_to_a_value() {
        let case = probe_cases()[0].clone();
        let report = compare(&case, &[Some(1.0), None], &[Some(1.0), Some(2.0)]);
        assert!(!report.ok);
        assert_eq!(report.mismatches, 1);
    }

    #[test]
    fn two_nulls_are_equal() {
        let case = probe_cases()[0].clone();
        let report = compare(&case, &[None, Some(1.0)], &[None, Some(1.0)]);
        assert!(report.ok);
    }

    #[test]
    fn a_difference_inside_the_tolerance_passes() {
        let case = probe_cases()[0].clone();
        let report = compare(&case, &[Some(1.0)], &[Some(1.0 + TOLERANCE / 2.0)]);
        assert!(report.ok, "容差内的偏差不该算不一致");
    }

    #[test]
    fn a_difference_outside_the_tolerance_fails() {
        let case = probe_cases()[0].clone();
        let report = compare(&case, &[Some(1.0)], &[Some(1.0 + TOLERANCE * 10.0)]);
        assert!(!report.ok);
        assert!(report.max_abs_diff > TOLERANCE);
        assert!(report.first_mismatch.is_some());
    }

    #[test]
    fn a_length_mismatch_fails_the_case() {
        let case = probe_cases()[0].clone();
        let report = compare(&case, &[Some(1.0)], &[Some(1.0), Some(2.0)]);
        assert!(!report.ok);
    }
}
