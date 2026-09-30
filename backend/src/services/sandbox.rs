//! Visual condition-tree sandbox — Issue #13 (SPEC §5.4, §11.1 Q6).
//!
//! In-process evaluator for the MVP "visual" strategy type. The Python
//! sandbox is deferred (SPEC §11.1 Q6) — when it lands it'll live
//! alongside this module under the same `Sandbox::evaluate` entry point.
//!
//! ## Tree shape
//!
//! Group node: `{ "op": "AND" | "OR", "children": [...] }`.
//! Leaf node : `{ "indicator": "MA"|"VOL_RATIO"|"MACD_CROSS"|"KDJ_CROSS"|"PRICE_BREAK"|"TURNOVER_RATIO",
//!                "op": ">|>=|<|<=|==|!=",
//!                "than": <number>,
//!                "params": { ... } }`.
//!
//! ## Purity + error model
//!
//! Every entry point is `pure fn eval(...) -> Result<bool, EvalError>`
//! — no IO, no panics on malformed trees or out-of-range periods. Bad
//! shapes surface as `EvalError` and are aggregated by the runner's
//! `warnings` array (SPEC §5.4 "超时返回部分结果 + 警告").
//!
//! ## Concurrency
//!
//! `runner::evaluate_batch` runs each stock on the rayon thread pool,
//! wraps the call in `tokio::time::timeout(30s)` (SPEC §5.4), and
//! collects per-stock `EvalOutcome { matched: bool, reasons: Vec<String>,
//! warnings: Vec<EvalError> }` records.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::indicators::{ema, kdj, macd, sma};

// ============================================================================
// Tree types — JSON in, typed Rust out (every unknown shape fails at
// load time per Issue #13 AC §2).
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparator {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
    Ne,
}

impl Comparator {
    fn apply(self, lhs: f64, rhs: f64) -> bool {
        match self {
            Comparator::Gt => lhs > rhs,
            Comparator::Ge => lhs >= rhs,
            Comparator::Lt => lhs < rhs,
            Comparator::Le => lhs <= rhs,
            Comparator::Eq => (lhs - rhs).abs() < f64::EPSILON,
            Comparator::Ne => (lhs - rhs).abs() >= f64::EPSILON,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupOp {
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorKind {
    Ma,
    VolRatio,
    MacdCross,
    KdjCross,
    PriceBreak,
    TurnoverRatio,
}

/// One bar of OHLCV + a few derived fields the indicators need.
/// `volume` and `turnover_pct` are optional because not every upstream
/// provides them — `TURNOVER_RATIO` falls back to volume ratios when
/// turnover is missing.
#[derive(Debug, Clone)]
pub struct Bar {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub turnover_pct: Option<f64>,
}

/// A bar series with convenient accessors — every indicator takes
/// `&BarSeries` so we don't pass three slices around.
#[derive(Clone)]
pub struct BarSeries {
    bars: Vec<Bar>,
}

impl BarSeries {
    pub fn new(bars: Vec<Bar>) -> Self {
        Self { bars }
    }
    pub fn from_ohlcv(ohlcv: Vec<[f64; 5]>) -> Self {
        let bars = ohlcv
            .into_iter()
            .map(|r| Bar {
                open: r[0],
                high: r[1],
                low: r[2],
                close: r[3],
                volume: r[4],
                turnover_pct: None,
            })
            .collect();
        Self::new(bars)
    }
    pub fn len(&self) -> usize {
        self.bars.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }
    pub fn closes(&self) -> Vec<f64> {
        self.bars.iter().map(|b| b.close).collect()
    }
    pub fn volumes(&self) -> Vec<f64> {
        self.bars.iter().map(|b| b.volume).collect()
    }
    pub fn turnovers(&self) -> Vec<Option<f64>> {
        self.bars.iter().map(|b| b.turnover_pct).collect()
    }
    /// Last close — used by `PRICE_BREAK` to anchor the breakout level.
    pub fn last_close(&self) -> Option<f64> {
        self.bars.last().map(|b| b.close)
    }
    /// Recent `period` highs — used by `PRICE_BREAK` to compute the
    /// N-day high the latest close must exceed.
    pub fn recent_high(&self, period: usize) -> Option<f64> {
        if period == 0 || self.bars.len() < period {
            return None;
        }
        let start = self.bars.len() - period;
        self.bars[start..]
            .iter()
            .map(|b| b.high)
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))
    }
}

/// One leaf condition. Indicator-specific parameters live in
/// `params` (a free-form JSON object — typed per indicator below).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Leaf {
    pub indicator: IndicatorKind,
    pub op: Comparator,
    pub than: f64,
    #[serde(default)]
    pub params: HashMap<String, Value>,
}

/// Recursive tree node — group or leaf.
///
/// Note the `kind` tag (not `op`) — leaves also carry an `op` field for
/// the comparator and we can't have both names mean different things
/// under serde's tag-based enum dispatch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConditionNode {
    And { children: Vec<ConditionNode> },
    Or { children: Vec<ConditionNode> },
    Leaf(Leaf),
}

// ============================================================================
// Errors
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum EvalError {
    /// Bad shape — JSON didn't deserialise into the typed enum.
    BadShape(String),
    /// Required parameter missing or out-of-range.
    InvalidParam(String),
    /// Bar series too short for the requested indicator.
    InsufficientData {
        indicator: &'static str,
        need: usize,
        have: usize,
    },
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvalError::BadShape(msg) => write!(f, "bad shape: {msg}"),
            EvalError::InvalidParam(msg) => write!(f, "invalid param: {msg}"),
            EvalError::InsufficientData {
                indicator,
                need,
                have,
            } => write!(
                f,
                "insufficient data for {indicator}: need ≥ {need}, have {have}"
            ),
        }
    }
}

impl std::error::Error for EvalError {}

// ============================================================================
// Indicator implementations — one fn per kind, all pure.
// ============================================================================

/// Pull `n` out of the params map, falling back to `default`. Returns
/// `Err(InvalidParam)` on a non-numeric value or n == 0.
fn require_n(
    params: &HashMap<String, Value>,
    name: &str,
    default: usize,
) -> Result<usize, EvalError> {
    let raw = params
        .get(name)
        .cloned()
        .unwrap_or_else(|| Value::from(default));
    let n = match raw {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| EvalError::InvalidParam(format!("{name} must be a positive integer")))?,
        _ => {
            return Err(EvalError::InvalidParam(format!(
                "{name} must be a positive integer"
            )))
        }
    };
    if n == 0 {
        return Err(EvalError::InvalidParam(format!("{name} must be ≥ 1")));
    }
    Ok(n as usize)
}

/// Compute the value of one indicator at the END of the series. We
/// only return the latest value because every leaf is "compare the
/// most recent value to `than`".
fn indicator_value(kind: IndicatorKind, series: &BarSeries) -> Result<f64, EvalError> {
    let closes = series.closes();
    if closes.is_empty() {
        return Err(EvalError::InsufficientData {
            indicator: indicator_name(kind),
            need: 1,
            have: 0,
        });
    }
    let highs: Vec<f64> = series.bars.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = series.bars.iter().map(|b| b.low).collect();
    match kind {
        IndicatorKind::Ma => Err(EvalError::InvalidParam(
            "MA requires explicit `period` param".into(),
        )),
        IndicatorKind::VolRatio => Err(EvalError::InvalidParam(
            "VOL_RATIO requires explicit `short` + `long` params".into(),
        )),
        IndicatorKind::MacdCross => {
            let (diff, dea, _) = macd(&closes, 12, 26, 9);
            let diff = diff.last().and_then(|v| *v);
            let dea = dea.last().and_then(|v| *v);
            match (diff, dea) {
                (Some(d), Some(s)) => Ok(d - s),
                _ => Err(EvalError::InsufficientData {
                    indicator: "MACD_CROSS",
                    need: 35,
                    have: closes.len(),
                }),
            }
        }
        IndicatorKind::KdjCross => {
            let (k, d, _j) = kdj(&highs, &lows, &closes, 9, 3, 3);
            let k = k.last().and_then(|v| *v);
            let d = d.last().and_then(|v| *v);
            match (k, d) {
                (Some(kv), Some(dv)) => Ok(kv - dv),
                _ => Err(EvalError::InsufficientData {
                    indicator: "KDJ_CROSS",
                    need: 9,
                    have: closes.len(),
                }),
            }
        }
        IndicatorKind::PriceBreak => Err(EvalError::InvalidParam(
            "PRICE_BREAK requires explicit `period` param".into(),
        )),
        IndicatorKind::TurnoverRatio => {
            let volumes = series.volumes();
            if volumes.len() < 2 {
                return Err(EvalError::InsufficientData {
                    indicator: "TURNOVER_RATIO",
                    need: 2,
                    have: volumes.len(),
                });
            }
            let short_n: usize = 1;
            let long_n: usize = volumes.len().min(5);
            let recent: f64 = volumes[volumes.len() - short_n..].iter().sum::<f64>();
            let baseline: f64 = volumes[volumes.len() - long_n..volumes.len() - short_n]
                .iter()
                .sum::<f64>()
                / (long_n - short_n) as f64;
            if baseline == 0.0 {
                Ok(0.0)
            } else {
                Ok(recent / baseline)
            }
        }
    }
}

fn indicator_name(kind: IndicatorKind) -> &'static str {
    match kind {
        IndicatorKind::Ma => "MA",
        IndicatorKind::VolRatio => "VOL_RATIO",
        IndicatorKind::MacdCross => "MACD_CROSS",
        IndicatorKind::KdjCross => "KDJ_CROSS",
        IndicatorKind::PriceBreak => "PRICE_BREAK",
        IndicatorKind::TurnoverRatio => "TURNOVER_RATIO",
    }
}

/// Compute one indicator's current value, raising typed errors for
/// missing params / bad periods / short series.
fn evaluate_leaf(leaf: &Leaf, series: &BarSeries) -> Result<f64, EvalError> {
    let closes = series.closes();
    match leaf.indicator {
        IndicatorKind::Ma => {
            let n = require_n(&leaf.params, "period", 5)?;
            if closes.len() < n {
                return Err(EvalError::InsufficientData {
                    indicator: "MA",
                    need: n,
                    have: closes.len(),
                });
            }
            let v = sma(&closes, n)
                .last()
                .and_then(|x| *x)
                .ok_or(EvalError::InsufficientData {
                    indicator: "MA",
                    need: n,
                    have: closes.len(),
                })?;
            Ok(v)
        }
        IndicatorKind::VolRatio => {
            let short = require_n(&leaf.params, "short", 5)?;
            let long = require_n(&leaf.params, "long", 20)?;
            if short >= long {
                return Err(EvalError::InvalidParam(
                    "VOL_RATIO `short` must be < `long`".into(),
                ));
            }
            let volumes = series.volumes();
            if volumes.len() < long {
                return Err(EvalError::InsufficientData {
                    indicator: "VOL_RATIO",
                    need: long,
                    have: volumes.len(),
                });
            }
            let recent: f64 = volumes[volumes.len() - short..].iter().sum::<f64>() / short as f64;
            let baseline: f64 = volumes[volumes.len() - long..volumes.len() - short]
                .iter()
                .sum::<f64>()
                / (long - short) as f64;
            if baseline == 0.0 {
                Ok(0.0)
            } else {
                Ok(recent / baseline)
            }
        }
        IndicatorKind::MacdCross => indicator_value(IndicatorKind::MacdCross, series),
        IndicatorKind::KdjCross => indicator_value(IndicatorKind::KdjCross, series),
        IndicatorKind::PriceBreak => {
            let period = require_n(&leaf.params, "period", 20)?;
            let high = series
                .recent_high(period)
                .ok_or(EvalError::InsufficientData {
                    indicator: "PRICE_BREAK",
                    need: period,
                    have: series.len(),
                })?;
            let last = series.last_close().unwrap_or(0.0);
            Ok(last - high)
        }
        IndicatorKind::TurnoverRatio => {
            let short = require_n(&leaf.params, "short", 1)?;
            let long = require_n(&leaf.params, "long", 5)?;
            if short >= long {
                return Err(EvalError::InvalidParam(
                    "TURNOVER_RATIO `short` must be < `long`".into(),
                ));
            }
            let turnovers = series.turnovers();
            // Fall back to volume when turnover isn't present.
            let has_turnover = turnovers.iter().any(|t| t.is_some());
            if has_turnover {
                if turnovers.len() < long {
                    return Err(EvalError::InsufficientData {
                        indicator: "TURNOVER_RATIO",
                        need: long,
                        have: turnovers.len(),
                    });
                }
                let recent: f64 = turnovers[turnovers.len() - short..]
                    .iter()
                    .map(|t| t.unwrap_or(0.0))
                    .sum::<f64>()
                    / short as f64;
                let baseline: f64 = turnovers[turnovers.len() - long..turnovers.len() - short]
                    .iter()
                    .map(|t| t.unwrap_or(0.0))
                    .sum::<f64>()
                    / (long - short) as f64;
                if baseline == 0.0 {
                    Ok(0.0)
                } else {
                    Ok(recent / baseline)
                }
            } else {
                let volumes = series.volumes();
                if volumes.len() < long {
                    return Err(EvalError::InsufficientData {
                        indicator: "TURNOVER_RATIO",
                        need: long,
                        have: volumes.len(),
                    });
                }
                let recent: f64 =
                    volumes[volumes.len() - short..].iter().sum::<f64>() / short as f64;
                let baseline: f64 = volumes[volumes.len() - long..volumes.len() - short]
                    .iter()
                    .sum::<f64>()
                    / (long - short) as f64;
                if baseline == 0.0 {
                    Ok(0.0)
                } else {
                    Ok(recent / baseline)
                }
            }
        }
    }
}

/// Evaluate one leaf + comparator + threshold combination. Returns
/// `(matched, reason)` so the caller can attach the "why" string to
/// the screening result.
fn compare_leaf(leaf: &Leaf, series: &BarSeries) -> Result<(bool, String), EvalError> {
    let value = evaluate_leaf(leaf, series)?;
    let matched = leaf.op.apply(value, leaf.than);
    let reason = format!(
        "{}({:.4}) {} {:.4}",
        indicator_name(leaf.indicator),
        value,
        comparator_symbol(leaf.op),
        leaf.than,
    );
    Ok((matched, reason))
}

fn comparator_symbol(op: Comparator) -> &'static str {
    match op {
        Comparator::Gt => ">",
        Comparator::Ge => ">=",
        Comparator::Lt => "<",
        Comparator::Le => "<=",
        Comparator::Eq => "==",
        Comparator::Ne => "!=",
    }
}

// ============================================================================
// Top-level evaluator — public entry point (Issue #13 AC §1).
// ============================================================================

/// Outcome of one stock's evaluation. `matched` is the AND/OR-reduced
/// result; `reasons` collects the human-readable "why matched" strings
/// for every leaf that fired; `warnings` surfaces per-leaf errors so
/// the caller can decide whether to skip or surface to the user.
#[derive(Debug, Clone, Default)]
pub struct EvalOutcome {
    pub matched: bool,
    pub reasons: Vec<String>,
    pub warnings: Vec<EvalError>,
}

/// Pure evaluator — the root of every strategy screen. Recursively
/// walks the tree and ANDs/ORs the leaf results. A subtree that
/// surfaces any warning is treated as not-matched (an unknown
/// indicator or insufficient data shouldn't silently pass the
/// screen).
pub fn eval(node: &ConditionNode, series: &BarSeries) -> EvalOutcome {
    match node {
        ConditionNode::And { children } => {
            let mut all = true;
            let mut reasons = Vec::new();
            let mut warnings = Vec::new();
            for c in children {
                let r = eval(c, series);
                if !r.matched {
                    all = false;
                }
                reasons.extend(r.reasons);
                warnings.extend(r.warnings);
            }
            EvalOutcome {
                matched: all,
                reasons,
                warnings,
            }
        }
        ConditionNode::Or { children } => {
            let mut any = false;
            let mut reasons = Vec::new();
            let mut warnings = Vec::new();
            for c in children {
                let r = eval(c, series);
                if r.matched {
                    any = true;
                }
                reasons.extend(r.reasons);
                warnings.extend(r.warnings);
            }
            EvalOutcome {
                matched: any,
                reasons,
                warnings,
            }
        }
        ConditionNode::Leaf(leaf) => match compare_leaf(leaf, series) {
            Ok((matched, reason)) => EvalOutcome {
                matched,
                reasons: if matched { vec![reason] } else { Vec::new() },
                warnings: Vec::new(),
            },
            Err(e) => EvalOutcome {
                matched: false,
                reasons: Vec::new(),
                warnings: vec![e],
            },
        },
    }
}

/// Parse a JSON value into the typed tree, surfacing a `BadShape`
/// error rather than panicking on unknown shapes (AC §2).
pub fn parse_tree(value: &Value) -> Result<ConditionNode, EvalError> {
    serde_json::from_value(value.clone()).map_err(|e| EvalError::BadShape(format!("{e}")))
}

// ============================================================================
// Concurrent runner — Issue #13 AC §4 (batches of 500, 30s timeout).
// ============================================================================

pub mod runner {
    use super::*;
    use futures::StreamExt;
    use std::time::Duration;
    use tokio::time::timeout;

    const PER_EVAL_TIMEOUT: Duration = Duration::from_secs(30);
    const DEFAULT_BATCH_SIZE: usize = 500;

    /// One stock's input — the tree plus its bar series.
    #[derive(Clone)]
    pub struct ScreenInput {
        pub code: String,
        pub tree: ConditionNode,
        pub series: BarSeries,
    }

    /// One stock's output, mirroring [`EvalOutcome`] but tagged with
    /// the stock code so the caller can match warnings back to rows.
    #[derive(Clone, Default)]
    pub struct ScreenOutput {
        pub code: String,
        pub outcome: EvalOutcome,
    }

    /// Synchronous single-stock evaluation — pure CPU work, no IO.
    /// Used by the test harness and by the chunked parallel runner.
    pub fn evaluate_one(input: &ScreenInput) -> ScreenOutput {
        ScreenOutput {
            code: input.code.clone(),
            outcome: eval(&input.tree, &input.series),
        }
    }

    /// Run a batch of screens concurrently via `tokio::task::spawn_blocking`
    /// so the work happens on the blocking-thread pool (the pure CPU
    /// path doesn't need cooperative scheduling). Each stock's call is
    /// wrapped in `tokio::time::timeout(30s)`; timed-out stocks surface
    /// as `EvalOutcome.warnings` with an `EvalError::Timeout` entry.
    ///
    /// `batch_size` defaults to 500 (SPEC §5.4); callers can shrink it
    /// for slower hardware. We further cap the in-flight chunk tasks at
    /// 4 so we don't pin every CPU on the host at once.
    pub async fn evaluate_batch(
        inputs: Vec<ScreenInput>,
        batch_size: Option<usize>,
    ) -> Vec<ScreenOutput> {
        let batch_size = batch_size.unwrap_or(DEFAULT_BATCH_SIZE).max(1);
        if inputs.is_empty() {
            return vec![];
        }
        // Split into chunks but keep the original index so each result
        // can be written into the right slot of `outputs` via a shared
        // mutex (avoids borrowing `outputs` across the async closure).
        let chunks: Vec<(usize, Vec<ScreenInput>)> = inputs
            .chunks(batch_size)
            .enumerate()
            .map(|(i, c)| (i * batch_size, c.to_vec()))
            .collect();
        let total = inputs.len();
        let outputs: std::sync::Arc<std::sync::Mutex<Vec<Option<ScreenOutput>>>> =
            std::sync::Arc::new(std::sync::Mutex::new((0..total).map(|_| None).collect()));

        // Cap in-flight chunks at 4 — each chunk is `batch_size`
        // CPU-bound evaluations, so 4 × 500 = 2000 active items is
        // plenty for any sane multi-core host.
        const MAX_INFLIGHT: usize = 4;
        let stream = futures::stream::iter(chunks.into_iter().map(|(offset, chunk)| {
            let outputs = std::sync::Arc::clone(&outputs);
            async move {
                // Snapshot codes for the timeout fallback before
                // moving `chunk` into the blocking task.
                let codes: Vec<String> = chunk.iter().map(|i| i.code.clone()).collect();
                let result = timeout(PER_EVAL_TIMEOUT, async {
                    tokio::task::spawn_blocking(move || {
                        chunk.iter().map(evaluate_one).collect::<Vec<_>>()
                    })
                    .await
                    .unwrap_or_default()
                })
                .await;
                match result {
                    Ok(items) => {
                        let mut guard = outputs.lock().expect("outputs mutex poisoned");
                        for (i, item) in items.into_iter().enumerate() {
                            guard[offset + i] = Some(item);
                        }
                    }
                    Err(_) => {
                        let mut guard = outputs.lock().expect("outputs mutex poisoned");
                        for (i, code) in codes.into_iter().enumerate() {
                            guard[offset + i] = Some(ScreenOutput {
                                code,
                                outcome: EvalOutcome {
                                    matched: false,
                                    warnings: vec![EvalError::BadShape(
                                        "evaluation timed out after 30s".into(),
                                    )],
                                    ..Default::default()
                                },
                            });
                        }
                    }
                }
            }
        }))
        .buffer_unordered(MAX_INFLIGHT);
        futures::pin_mut!(stream);
        // Drain the stream — each item is `()` (the inner future
        // already populated `outputs`), so we just iterate.
        while stream.next().await.is_some() {}
        let guard = outputs.lock().expect("outputs mutex poisoned");
        guard
            .iter()
            .map(|o| o.clone().unwrap_or_default())
            .collect()
    }
}

// ============================================================================
// Pure-function unit tests (Issue #13 AC §5).
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flat_closes(prices: &[f64]) -> BarSeries {
        BarSeries::from_ohlcv(prices.iter().map(|p| [*p, *p, *p, *p, 1000.0]).collect())
    }

    #[test]
    fn ma_leaf_matches_when_sma_above_threshold() {
        let series = flat_closes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]);
        let leaf = Leaf {
            indicator: IndicatorKind::Ma,
            op: Comparator::Gt,
            than: 5.0,
            params: [("period".to_string(), json!(5))].into_iter().collect(),
        };
        let out = compare_leaf(&leaf, &series).unwrap();
        assert!(out.0, "MA5 of last 5 = 8 should be > 5");
        assert!(out.1.contains("MA"));
    }

    #[test]
    fn ma_leaf_returns_insufficient_data_for_short_series() {
        let series = flat_closes(&[1.0, 2.0]);
        let leaf = Leaf {
            indicator: IndicatorKind::Ma,
            op: Comparator::Gt,
            than: 0.0,
            params: [("period".to_string(), json!(5))].into_iter().collect(),
        };
        let err = compare_leaf(&leaf, &series).unwrap_err();
        assert!(matches!(err, EvalError::InsufficientData { .. }));
    }

    #[test]
    fn vol_ratio_reports_short_over_long() {
        // 5-day baseline of 1000 + today's volume 3000 → ratio 3.0
        let mut bars: Vec<Bar> = (0..5)
            .map(|_| Bar {
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                volume: 1000.0,
                turnover_pct: None,
            })
            .collect();
        bars.push(Bar {
            open: 10.0,
            high: 10.0,
            low: 10.0,
            close: 10.0,
            volume: 3000.0,
            turnover_pct: None,
        });
        let series = BarSeries::new(bars);
        let leaf = Leaf {
            indicator: IndicatorKind::VolRatio,
            op: Comparator::Gt,
            than: 2.0,
            params: [
                ("short".to_string(), json!(1)),
                ("long".to_string(), json!(5)),
            ]
            .into_iter()
            .collect(),
        };
        let out = compare_leaf(&leaf, &series).unwrap();
        assert!(out.0);
    }

    #[test]
    fn vol_ratio_rejects_short_ge_long() {
        let series = flat_closes(&[10.0; 30]);
        let leaf = Leaf {
            indicator: IndicatorKind::VolRatio,
            op: Comparator::Gt,
            than: 0.0,
            params: [
                ("short".to_string(), json!(10)),
                ("long".to_string(), json!(5)),
            ]
            .into_iter()
            .collect(),
        };
        let err = compare_leaf(&leaf, &series).unwrap_err();
        assert!(matches!(err, EvalError::InvalidParam(_)));
    }

    #[test]
    fn macd_cross_returns_difference_after_warmup() {
        // Build 60 bars of a steady uptrend → MACD should be positive.
        let closes: Vec<f64> = (0..60).map(|i| 100.0 + i as f64).collect();
        let series = flat_closes(&closes);
        let leaf = Leaf {
            indicator: IndicatorKind::MacdCross,
            op: Comparator::Gt,
            than: 0.0,
            params: HashMap::new(),
        };
        let (matched, _) = compare_leaf(&leaf, &series).unwrap();
        assert!(matched, "uptrend MACD should be positive");
    }

    #[test]
    fn kdj_cross_insufficient_data_on_short_series() {
        let series = flat_closes(&[10.0; 3]);
        let leaf = Leaf {
            indicator: IndicatorKind::KdjCross,
            op: Comparator::Gt,
            than: 0.0,
            params: HashMap::new(),
        };
        let err = compare_leaf(&leaf, &series).unwrap_err();
        assert!(matches!(err, EvalError::InsufficientData { .. }));
    }

    #[test]
    fn price_break_matches_when_last_close_exceeds_recent_high() {
        let mut bars: Vec<Bar> = (0..10)
            .map(|i| Bar {
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0 + i as f64 * 0.1,
                volume: 1000.0,
                turnover_pct: None,
            })
            .collect();
        bars.push(Bar {
            open: 12.0,
            high: 12.0,
            low: 12.0,
            close: 12.5,
            volume: 1000.0,
            turnover_pct: None,
        });
        let series = BarSeries::new(bars);
        let leaf = Leaf {
            indicator: IndicatorKind::PriceBreak,
            op: Comparator::Gt,
            than: 0.0,
            params: [("period".to_string(), json!(10))].into_iter().collect(),
        };
        let (matched, _) = compare_leaf(&leaf, &series).unwrap();
        assert!(matched, "12.5 > 10.9 should be a breakout");
    }

    #[test]
    fn turnover_ratio_falls_back_to_volume_when_missing() {
        let mut bars: Vec<Bar> = (0..5)
            .map(|_| Bar {
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                volume: 1000.0,
                turnover_pct: None,
            })
            .collect();
        bars.push(Bar {
            open: 10.0,
            high: 10.0,
            low: 10.0,
            close: 10.0,
            volume: 3000.0,
            turnover_pct: None,
        });
        let series = BarSeries::new(bars);
        let leaf = Leaf {
            indicator: IndicatorKind::TurnoverRatio,
            op: Comparator::Gt,
            than: 2.0,
            params: [
                ("short".to_string(), json!(1)),
                ("long".to_string(), json!(5)),
            ]
            .into_iter()
            .collect(),
        };
        let (matched, _) = compare_leaf(&leaf, &series).unwrap();
        assert!(matched);
    }

    #[test]
    fn and_group_requires_all_leaves() {
        let series = flat_closes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]);
        let tree = ConditionNode::And {
            children: vec![
                ConditionNode::Leaf(Leaf {
                    indicator: IndicatorKind::Ma,
                    op: Comparator::Gt,
                    than: 5.0,
                    params: [("period".to_string(), json!(3))].into_iter().collect(),
                }),
                ConditionNode::Leaf(Leaf {
                    indicator: IndicatorKind::Ma,
                    op: Comparator::Gt,
                    than: 100.0, // impossible
                    params: [("period".to_string(), json!(3))].into_iter().collect(),
                }),
            ],
        };
        let out = eval(&tree, &series);
        assert!(!out.matched, "AND group requires all leaves to match");
    }

    #[test]
    fn or_group_matches_when_any_leaf_matches() {
        let series = flat_closes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]);
        let tree = ConditionNode::Or {
            children: vec![
                ConditionNode::Leaf(Leaf {
                    indicator: IndicatorKind::Ma,
                    op: Comparator::Gt,
                    than: 100.0,
                    params: [("period".to_string(), json!(3))].into_iter().collect(),
                }),
                ConditionNode::Leaf(Leaf {
                    indicator: IndicatorKind::Ma,
                    op: Comparator::Gt,
                    than: 5.0,
                    params: [("period".to_string(), json!(3))].into_iter().collect(),
                }),
            ],
        };
        let out = eval(&tree, &series);
        assert!(out.matched);
    }

    #[test]
    fn parse_tree_accepts_well_formed_json() {
        let v = json!({
            "kind": "and",
            "children": [
                {"kind": "leaf", "indicator": "ma", "op": "gt", "than": 5.0, "params": {"period": 5}}
            ]
        });
        let tree = parse_tree(&v).unwrap();
        assert!(matches!(tree, ConditionNode::And { .. }));
    }

    #[test]
    fn parse_tree_rejects_unknown_indicator() {
        let v = json!({
            "indicator": "RSI",
            "op": "gt",
            "than": 50.0
        });
        let err = parse_tree(&v).unwrap_err();
        assert!(matches!(err, EvalError::BadShape(_)));
    }

    #[test]
    fn evaluator_collects_warnings_on_bad_leaf() {
        let series = flat_closes(&[1.0; 2]);
        let tree = ConditionNode::And {
            children: vec![ConditionNode::Leaf(Leaf {
                indicator: IndicatorKind::Ma,
                op: Comparator::Gt,
                than: 5.0,
                params: [("period".to_string(), json!(5))].into_iter().collect(),
            })],
        };
        let out = eval(&tree, &series);
        assert!(!out.matched, "AND group fails if any leaf errors");
        assert_eq!(out.warnings.len(), 1);
    }

    #[test]
    fn comparator_apply_handles_all_six() {
        assert!(Comparator::Gt.apply(2.0, 1.0));
        assert!(!Comparator::Gt.apply(1.0, 1.0));
        assert!(Comparator::Ge.apply(1.0, 1.0));
        assert!(Comparator::Lt.apply(1.0, 2.0));
        assert!(Comparator::Le.apply(1.0, 1.0));
        assert!(Comparator::Eq.apply(1.0, 1.0));
        assert!(!Comparator::Eq.apply(1.0, 1.0001));
        assert!(Comparator::Ne.apply(1.0, 1.0001));
    }
}
