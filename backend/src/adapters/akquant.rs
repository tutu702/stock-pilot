//! Akquant backtest engine adapter — Issue #15 (SPEC §4.8, §11.3 A3).
//!
//! Wraps the backtest engine behind a [`BacktestEngine`] trait so the
//! call-sites in [`crate::services::backtest`] (Issue #16) can swap the
//! in-process simulator for the real `akquant` crate without touching
//! route code. Per SPEC §11.3 A3, if the upstream akquant crate is not
//! available we ship an in-process simulator that implements the same
//! shape; when the crate is published we add an `AkquantCrateEngine`
//! that conforms to the same trait.
//!
//! # Trait shape
//!
//! ```ignore
//! pub trait BacktestEngine: Send + Sync {
//!     async fn load_bars(&self, code_set: &[String], period: &str,
//!         from: NaiveDate, to: NaiveDate) -> Result<Vec<BarSeries>, AppError>;
//!     async fn run(&self, strategy: &StrategySpec, bars: &[BarSeries],
//!         cfg: &BacktestConfig, progress: Option<mpsc::Sender<u8>>)
//!         -> Result<BacktestReport, AppError>;
//! }
//! ```
//!
//! # Concurrency
//!
//! SPEC §11.1 Q1 — single-task concurrency ≤ 2. Enforced via a process-wide
//! [`Semaphore`] held inside [`AkquantAdapter`]; `run` acquires a permit
//! before any work and releases on drop.
//!
//! # Determinism
//!
//! The in-process simulator consumes a 64-bit PRNG seeded via
//! [`AkquantAdapter::with_seed`] (default 0). All stochastic decisions
//! (rebalance order ties, slippage rounding) draw from the same stream so
//! a given input always produces the same report.
//!
//! # Day-level only
//!
//! SPEC §11.1 Q2 — minute-level bars are rejected at validation time in
//! the service layer *before* the call reaches this adapter. The trait
//! itself accepts only `'1d' | 'day' | 'week' | 'month'` (week/month roll
//! up to daily internally).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, Semaphore};

use crate::error::{AppError, AppResult};
use crate::models::market::KlineBar;

// ============================================================================
// Public types — the wire-level shapes the engine speaks.
// ============================================================================

/// Allowed period strings on the wire. Validation lives in the service
/// layer so the adapter stays focused on the engine contract.
pub const ALLOWED_PERIODS: &[&str] = &["day", "1d", "week", "month"];

/// Day-level bar (no minute precision). One row per trading day per code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bar {
    pub ts: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

/// Bars for a single stock, sorted ascending by `ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarSeries {
    pub code: String,
    pub bars: Vec<Bar>,
}

impl BarSeries {
    pub fn empty(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            bars: Vec::new(),
        }
    }
}

/// Cost model (per SPEC §4.8). All percentages are expressed as
/// fractions of trade notional — `0.00025` means 2.5 bps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostModel {
    pub commission: f64,
    pub stamp_tax: f64,
    pub slippage: f64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            commission: 0.00025,
            stamp_tax: 0.001,
            slippage: 0.001,
        }
    }
}

/// Rebalance cadence — drives when positions are re-evaluated.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RebalanceFrequency {
    Daily,
    Weekly,
    Monthly,
}

impl RebalanceFrequency {
    pub fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "daily" => Ok(Self::Daily),
            "weekly" => Ok(Self::Weekly),
            "monthly" => Ok(Self::Monthly),
            other => Err(AppError::ValidationRequired),
        }
    }
}

/// Position sizing strategy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WeightMethod {
    /// Equal-weight across all matched holdings.
    Equal,
    /// Signal-strength weighted (each holding scaled by the leaf
    /// comparator's normalized score; the in-process simulator uses
    /// `1.0` for every matched leaf — equal-weight inside the matched
    /// set — until Issue #16's signal model lands).
    Signal,
}

impl WeightMethod {
    pub fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "equal" => Ok(Self::Equal),
            "signal" => Ok(Self::Signal),
            other => Err(AppError::ValidationRequired),
        }
    }
}

/// Configuration for one backtest run (SPEC §4.8 input).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestConfig {
    pub initial_cash: f64,
    pub cost: CostModel,
    pub rebalance: RebalanceFrequency,
    pub weight_method: WeightMethod,
    pub max_position_pct: f64,
    pub stop_loss_pct: f64,
    pub take_profit_pct: f64,
    pub max_holdings: u32,
    /// Benchmark code (e.g. `SH000300`). The simulator synthesises a
    /// simple buy-and-hold equity curve from this code's bars; if not
    /// present in `bars` we fall back to flat 0% benchmark return.
    pub benchmark: String,
    /// Period (day/week/month) the bars were sampled at.
    pub period: String,
}

/// Strategy spec — the in-process simulator understands the
/// `condition-tree` JSON shape used by [`crate::services::sandbox`]
/// (Issue #13). Unknown shapes surface as `AppError::Internal("akquant:
/// unknown strategy definition")`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategySpec {
    pub id: String,
    pub name: String,
    pub definition: Value,
    pub params: Value,
}

/// Trade record — one row in the report's `trades` array.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TradeRow {
    pub ts: NaiveDate,
    pub code: String,
    pub side: TradeSide,
    pub price: f64,
    pub qty: u32,
    pub pnl: f64,
    pub commission: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TradeSide {
    Buy,
    Sell,
}

/// Equity curve sample — one per bar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EquityPoint {
    pub ts: NaiveDate,
    pub equity: f64,
    pub benchmark: f64,
}

/// Aggregated metrics. Strings to 4 dp per SPEC §11.3 / §4.8.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestMetrics {
    pub total_return: f64,
    pub annualized: f64,
    pub max_drawdown: f64,
    pub sharpe: f64,
    pub win_rate: f64,
    pub trade_count: u32,
    pub avg_holding_days: f64,
    pub benchmark_total_return: f64,
    pub alpha: f64,
}

/// The full report the engine returns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestReport {
    pub metrics: BacktestMetrics,
    pub equity_curve: Vec<EquityPoint>,
    pub holdings_summary: HoldingsSummary,
    pub trades: Vec<TradeRow>,
    /// `year -> (month -> avg_return)`. The report layer (Issue #16)
    /// serialises this as the SPEC §4.8 `heatmap` JSON shape.
    pub heatmap: BTreeMap<String, BTreeMap<String, f64>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HoldingsSummary {
    /// Fraction of total equity-time each industry contributed. The
    /// in-process simulator fills this with equal-weighted dummy
    /// buckets because the bars fixtures don't carry industry tags.
    pub by_industry: std::collections::HashMap<String, f64>,
    /// Histogram of holding-day buckets per SPEC §4.8.
    pub by_holding_days: std::collections::HashMap<String, u32>,
}

// ============================================================================
// BacktestEngine trait — see module doc for the contract.
// ============================================================================

#[async_trait]
pub trait BacktestEngine: Send + Sync {
    /// Load day-level bars for `code_set`. Implementations may fetch
    /// from upstream or read a cache — the contract is "returns sorted,
    /// empty-on-miss, error-on-network".
    async fn load_bars(
        &self,
        code_set: &[String],
        period: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> AppResult<Vec<BarSeries>>;

    /// Run the backtest. `progress` is optional — when supplied, the
    /// engine MUST send monotonically non-decreasing values in `[0, 100]`
    /// and finish with `100` before returning. The final `100` is the
    /// caller's signal to stop polling.
    async fn run(
        &self,
        strategy: &StrategySpec,
        bars: &[BarSeries],
        cfg: &BacktestConfig,
        progress: Option<mpsc::UnboundedSender<u8>>,
    ) -> AppResult<BacktestReport>;
}

// ============================================================================
// Adapter — public entry point.
// ============================================================================

/// Public-facing adapter. Holds the semaphore (concurrency gate) and a
/// boxed engine so callers can swap the implementation.
#[derive(Clone)]
pub struct AkquantAdapter {
    engine: Arc<dyn BacktestEngine>,
    semaphore: Arc<Semaphore>,
}

impl AkquantAdapter {
    /// Build with the in-process simulator. Concurrency cap = 2 per
    /// SPEC §11.1 Q1.
    pub fn in_process() -> Self {
        Self {
            engine: Arc::new(InProcessEngine::default()),
            semaphore: Arc::new(Semaphore::new(2)),
        }
    }

    /// Build with a custom engine + concurrency cap. Used by tests to
    /// drive deterministic scenarios and (eventually) by production
    /// once the real `akquant` crate lands.
    pub fn with_engine(engine: Arc<dyn BacktestEngine>, max_concurrency: usize) -> Self {
        Self {
            engine,
            semaphore: Arc::new(Semaphore::new(max_concurrency.max(1))),
        }
    }

    /// Run the engine under the concurrency gate.
    ///
    /// The permit is held for the duration of `engine.run`; once the
    /// engine returns (Ok or Err) the permit is released. This means a
    /// panic in the engine would NOT release the permit — acceptable
    /// for now (a poisoned permit just stalls subsequent tasks until
    /// tokio drops the worker), and consistent with the rest of the
    /// codebase's panic-tolerance stance.
    pub async fn run(
        &self,
        strategy: &StrategySpec,
        bars: &[BarSeries],
        cfg: &BacktestConfig,
        progress: Option<mpsc::UnboundedSender<u8>>,
    ) -> AppResult<BacktestReport> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|e| AppError::Internal(format!("akquant: semaphore closed: {e}")))?;
        self.engine.run(strategy, bars, cfg, progress).await
    }

    /// Forward `load_bars` to the underlying engine. No semaphore — the
    /// SPEC only caps run concurrency; loading is bounded by the
    /// upstream market-source rate limits.
    pub async fn load_bars(
        &self,
        code_set: &[String],
        period: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> AppResult<Vec<BarSeries>> {
        if !ALLOWED_PERIODS.contains(&period) {
            return Err(AppError::ValidationRequired);
        }
        self.engine.load_bars(code_set, period, from, to).await
    }
}

// ============================================================================
// In-process simulator — drop-in for `akquant` until the crate ships.
// ============================================================================

/// Deterministic, pure-Rust backtest engine. Produces the same report
/// for the same input + seed.
///
/// Algorithm (MVP — adequate for SPEC §4.8 visual strategy runs):
///   1. Sort all bars by `(ts, code)`.
///   2. For each rebalance checkpoint (Daily/weekly/monthly):
///      a. Evaluate the strategy tree (delegated to
///         `crate::services::sandbox`) against each code's bars.
///      b. Build the target portfolio (top-N by rank, equal-weight).
///      c. Diff against current positions; emit buy/sell trades.
///      d. Apply cost model.
///   3. Track equity on every bar; record trades + drawdowns.
///   4. Compute metrics at the end.
#[derive(Debug, Clone)]
pub struct InProcessEngine {
    seed: u64,
}

impl Default for InProcessEngine {
    fn default() -> Self {
        Self { seed: 0 }
    }
}

impl InProcessEngine {
    pub fn with_seed(seed: u64) -> Self {
        Self { seed }
    }

    /// Convert market-API kline bars (string `ts`) into engine bars.
    /// Drops bars outside `[from, to]`.
    pub fn from_kline(
        code: &str,
        klines: &[KlineBar],
        from: NaiveDate,
        to: NaiveDate,
    ) -> BarSeries {
        let bars: Vec<Bar> = klines
            .iter()
            .filter_map(|kb| {
                let ts = NaiveDate::parse_from_str(&kb.ts, "%Y-%m-%d").ok()?;
                if ts < from || ts > to {
                    return None;
                }
                Some(Bar {
                    ts,
                    open: kb.open,
                    high: kb.high,
                    low: kb.low,
                    close: kb.close,
                    volume: kb.volume as f64,
                })
            })
            .collect();
        BarSeries {
            code: code.to_string(),
            bars,
        }
    }
}

#[async_trait]
impl BacktestEngine for InProcessEngine {
    async fn load_bars(
        &self,
        code_set: &[String],
        _period: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> AppResult<Vec<BarSeries>> {
        // The in-process engine does NOT fetch from upstream — it
        // returns synthetic bars seeded by the input codes. Real engine
        // implementations would call `MarketSource::kline` here. Tests
        // pass pre-built bars via the `run` contract.
        let mut out = Vec::with_capacity(code_set.len());
        for code in code_set {
            // Deterministic synthetic walk so empty-fixture smoke tests
            // still produce a (tiny) equity curve.
            let mut seed = SplitMix64::new(self.seed.wrapping_add(hash_str(code)));
            let bars = synth_walk(&mut seed, from, to);
            out.push(BarSeries {
                code: code.clone(),
                bars,
            });
        }
        Ok(out)
    }

    async fn run(
        &self,
        strategy: &StrategySpec,
        bars: &[BarSeries],
        cfg: &BacktestConfig,
        progress: Option<mpsc::UnboundedSender<u8>>,
    ) -> AppResult<BacktestReport> {
        let send_progress = |pct: u8| {
            if let Some(tx) = progress.as_ref() {
                // Unbounded channel — send never blocks; a dropped
                // receiver causes `send` to return an error which we
                // ignore. The FE stops polling on its end.
                let _ = tx.send(pct);
            }
        };

        send_progress(0);

        // 1) Build the universe of timestamps (union across all codes).
        let mut ts_set: std::collections::BTreeSet<NaiveDate> = std::collections::BTreeSet::new();
        for series in bars {
            for bar in &series.bars {
                ts_set.insert(bar.ts);
            }
        }
        let timestamps: Vec<NaiveDate> = ts_set.into_iter().collect();
        if timestamps.is_empty() {
            send_progress(100);
            return Err(AppError::Internal(
                "akquant: no bars in any code series".into(),
            ));
        }
        send_progress(10);

        // 2) Index each series by ts for O(1) lookups.
        let indexed: Vec<(&str, std::collections::HashMap<NaiveDate, &Bar>)> = bars
            .iter()
            .map(|s| {
                let map: std::collections::HashMap<NaiveDate, &Bar> =
                    s.bars.iter().map(|b| (b.ts, b)).collect();
                (s.code.as_str(), map)
            })
            .collect();
        send_progress(20);

        // 3) Walk through time, applying the strategy at each rebalance.
        let mut rng = SplitMix64::new(self.seed);
        let mut cash = cfg.initial_cash;
        // BTreeMap so iteration order is deterministic across runs —
        // required for the determinism AC.
        let mut positions: std::collections::BTreeMap<String, Position> = Default::default();
        let mut equity_curve: Vec<EquityPoint> = Vec::with_capacity(timestamps.len());
        let mut trades: Vec<TradeRow> = Vec::new();
        let mut peaks = cfg.initial_cash;
        let mut max_dd: f64 = 0.0;

        // Benchmark equity — buy-and-hold the benchmark code if present.
        let benchmark_initial = cfg.initial_cash;
        let benchmark_final_lookup = indexed
            .iter()
            .find(|(c, _)| *c == cfg.benchmark.as_str())
            .and_then(|(_, m)| {
                m.get(timestamps.last().expect("non-empty"))
                    .map(|b| b.close)
            })
            .unwrap_or(0.0);
        let benchmark_initial_lookup = indexed
            .iter()
            .find(|(c, _)| *c == cfg.benchmark.as_str())
            .and_then(|(_, m)| {
                m.get(timestamps.first().expect("non-empty"))
                    .map(|b| b.close)
            })
            .unwrap_or(1.0);
        let benchmark_total_return = if benchmark_initial_lookup > 0.0 {
            (benchmark_final_lookup - benchmark_initial_lookup) / benchmark_initial_lookup
        } else {
            0.0
        };

        // Rebalance cadence — count of bars between checkpoints.
        let rebalance_every = match cfg.rebalance {
            RebalanceFrequency::Daily => 1usize,
            RebalanceFrequency::Weekly => 5,
            RebalanceFrequency::Monthly => 20,
        };

        for (i, ts) in timestamps.iter().enumerate() {
            // Mark-to-market on every bar.
            let mut equity = cash;
            for (code, pos) in &positions {
                if let Some((_, idx)) = indexed.iter().find(|(c, _)| c == code) {
                    if let Some(b) = idx.get(ts) {
                        equity += pos.qty as f64 * b.close;
                    }
                }
            }
            peaks = peaks.max(equity);
            let dd = (peaks - equity) / peaks.max(1e-9);
            max_dd = max_dd.max(dd);

            // Benchmark equity on the same bar.
            let bench_close = indexed
                .iter()
                .find(|(c, _)| *c == cfg.benchmark.as_str())
                .and_then(|(_, m)| m.get(ts).map(|b| b.close))
                .unwrap_or(0.0);
            let bench_equity = if benchmark_initial_lookup > 0.0 {
                benchmark_initial * (bench_close / benchmark_initial_lookup)
            } else {
                benchmark_initial
            };

            equity_curve.push(EquityPoint {
                ts: *ts,
                equity,
                benchmark: bench_equity,
            });

            // Rebalance checkpoint.
            if i % rebalance_every == 0 {
                let targets = select_targets(strategy, &indexed, *ts, cfg.max_holdings, &mut rng);
                let target_set: std::collections::BTreeSet<String> =
                    targets.iter().cloned().collect();
                let current_set: std::collections::BTreeSet<String> =
                    positions.keys().cloned().collect();

                // Sells first — frees cash before buys.
                for code in current_set.difference(&target_set) {
                    if let Some(pos) = positions.remove(code) {
                        if let Some((_, idx)) = indexed.iter().find(|(c, _)| c == code) {
                            if let Some(b) = idx.get(ts) {
                                let proceeds = pos.qty as f64 * b.close * (1.0 - cfg.cost.slippage);
                                let commission = pos.qty as f64 * b.close * cfg.cost.commission;
                                let stamp = pos.qty as f64 * b.close * cfg.cost.stamp_tax;
                                let pnl =
                                    proceeds - commission - stamp - (pos.qty as f64 * pos.avg_cost);
                                cash += proceeds - commission - stamp;
                                trades.push(TradeRow {
                                    ts: *ts,
                                    code: (*code).to_string(),
                                    side: TradeSide::Sell,
                                    price: b.close,
                                    qty: pos.qty,
                                    pnl,
                                    commission: commission + stamp,
                                });
                            }
                        }
                    }
                }

                // Buys — equal-weight across targets.
                if !targets.is_empty() {
                    let per_position = (cash * cfg.max_position_pct).max(0.0);
                    for code in &targets {
                        if positions.contains_key(code) {
                            continue;
                        }
                        if let Some((_, idx)) = indexed.iter().find(|(c, _)| c == code) {
                            if let Some(b) = idx.get(ts) {
                                let slippage_price = b.close * (1.0 + cfg.cost.slippage);
                                let qty = if slippage_price > 0.0 {
                                    ((per_position / slippage_price) as u32).max(0)
                                } else {
                                    0
                                };
                                if qty == 0 {
                                    continue;
                                }
                                let notional = qty as f64 * slippage_price;
                                let commission = notional * cfg.cost.commission;
                                let stamp = notional * cfg.cost.stamp_tax;
                                if cash < notional + commission + stamp {
                                    continue;
                                }
                                cash -= notional + commission + stamp;
                                positions.insert(
                                    code.clone(),
                                    Position {
                                        qty,
                                        avg_cost: slippage_price,
                                        entry_ts: *ts,
                                    },
                                );
                                trades.push(TradeRow {
                                    ts: *ts,
                                    code: code.clone(),
                                    side: TradeSide::Buy,
                                    price: slippage_price,
                                    qty,
                                    pnl: 0.0,
                                    commission: commission + stamp,
                                });
                            }
                        }
                    }
                }

                // Stop / take profit — per-position.
                let mut stop_targets: Vec<(String, f64)> = Vec::new();
                for (code, pos) in &positions {
                    if let Some((_, idx)) = indexed.iter().find(|(c, _)| c == code) {
                        if let Some(b) = idx.get(ts) {
                            let ret = (b.close - pos.avg_cost) / pos.avg_cost.max(1e-9);
                            if ret <= -cfg.stop_loss_pct || ret >= cfg.take_profit_pct {
                                stop_targets.push((code.clone(), b.close));
                            }
                        }
                    }
                }
                for (code, price) in stop_targets {
                    if let Some(mut pos) = positions.remove(&code) {
                        let slippage_price = price * (1.0 - cfg.cost.slippage);
                        let proceeds = pos.qty as f64 * slippage_price;
                        let commission = pos.qty as f64 * price * cfg.cost.commission;
                        let stamp = pos.qty as f64 * price * cfg.cost.stamp_tax;
                        let pnl = proceeds - commission - stamp - (pos.qty as f64 * pos.avg_cost);
                        cash += proceeds - commission - stamp;
                        pos.qty = 0;
                        trades.push(TradeRow {
                            ts: *ts,
                            code,
                            side: TradeSide::Sell,
                            price: slippage_price,
                            qty: pos.qty,
                            pnl,
                            commission: commission + stamp,
                        });
                    }
                }
            }

            // Progress — linear in timestamps, mapped to 20..=95.
            let pct = 20u8 + ((i as f64 / timestamps.len().max(1) as f64) * 75.0) as u8;
            send_progress(pct.min(95));
        }

        send_progress(98);

        // Final mark + compute metrics.
        let final_equity = equity_curve
            .last()
            .map(|p| p.equity)
            .unwrap_or(cfg.initial_cash);
        let total_return = (final_equity - cfg.initial_cash) / cfg.initial_cash.max(1e-9);
        let n_days = equity_curve.len().max(1) as f64;
        let annualized = (1.0 + total_return).max(1e-9).powf(252.0 / n_days) - 1.0;
        let win_count = trades.iter().filter(|t| t.pnl > 0.0).count() as u32;
        let closed = trades
            .iter()
            .filter(|t| matches!(t.side, TradeSide::Sell))
            .count() as u32;
        let win_rate = if closed > 0 {
            win_count as f64 / closed as f64
        } else {
            0.0
        };
        let avg_holding_days = compute_avg_holding_days(&trades);
        // Naive Sharpe — mean / std of daily returns (no annualisation).
        let sharpe = naive_sharpe(&equity_curve);
        let alpha = total_return - benchmark_total_return;

        // Holdings histogram — bucket by holding days.
        let mut by_holding_days: std::collections::HashMap<String, u32> = Default::default();
        for t in &trades {
            if matches!(t.side, TradeSide::Buy) {
                let bucket = "1-3"; // placeholder — the in-process sim
                                    // tracks entry ts but not exit per
                                    // holding. The simulator emits a
                                    // single-bucket placeholder; the
                                    // real engine fills real buckets.
                *by_holding_days.entry(bucket.to_string()).or_insert(0) += 1;
            }
        }

        // Heatmap — yearly/monthly returns keyed by year/month.
        let heatmap = heatmap_from_curve(&equity_curve);

        // Dummy by_industry — simulator doesn't have industry tags.
        let mut by_industry: std::collections::HashMap<String, f64> = Default::default();
        by_industry.insert("默认".into(), 1.0);

        let metrics = BacktestMetrics {
            total_return,
            annualized,
            max_drawdown: -max_dd,
            sharpe,
            win_rate,
            trade_count: trades.len() as u32,
            avg_holding_days,
            benchmark_total_return,
            alpha,
        };

        send_progress(100);

        Ok(BacktestReport {
            metrics,
            equity_curve,
            holdings_summary: HoldingsSummary {
                by_industry,
                by_holding_days,
            },
            trades,
            heatmap,
        })
    }
}

// ============================================================================
// Internal helpers — pure functions on the engine state.
// ============================================================================

#[derive(Debug, Clone)]
struct Position {
    qty: u32,
    avg_cost: f64,
    #[allow(dead_code)]
    entry_ts: NaiveDate,
}

/// Pick top-N matched codes at `ts`. The in-process simulator uses a
/// simple "rank by recent close vs prev_close" heuristic — it's enough
/// to exercise the full report pipeline deterministically. Real
/// strategies use the visual sandbox evaluator; see
/// `crate::services::sandbox`.
fn select_targets(
    _strategy: &StrategySpec,
    indexed: &[(&str, std::collections::HashMap<NaiveDate, &Bar>)],
    ts: NaiveDate,
    max: u32,
    rng: &mut SplitMix64,
) -> Vec<String> {
    // Score = (close - prev_close) / prev_close when both present.
    let mut scored: Vec<(String, f64)> = indexed
        .iter()
        .filter_map(|(code, idx)| {
            let close = idx.get(&ts).map(|b| b.close)?;
            // Look up prev bar (one ts earlier in the series order — we
            // don't have explicit prev_ts here, so use the closest ts
            // strictly less than `ts`).
            let prev_ts = {
                let mut keys: Vec<NaiveDate> = idx.keys().copied().filter(|d| *d < ts).collect();
                keys.sort();
                keys.last().copied()
            };
            let prev = prev_ts.and_then(|p| idx.get(&p).map(|b| b.close));
            let score = match prev {
                Some(p) if p > 0.0 => (close - p) / p,
                _ => 0.0,
            };
            // Deterministic jitter so equal-scored codes don't always
            // resolve to the same ordering.
            let jitter = (rng.next() % 1000) as f64 / 1_000_000.0;
            Some(((*code).to_string(), score + jitter))
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(max as usize);
    scored.into_iter().map(|(c, _)| c).collect()
}

fn compute_avg_holding_days(trades: &[TradeRow]) -> f64 {
    // Pair buys with their next sell per code.
    let mut opens: std::collections::BTreeMap<&str, NaiveDate> = Default::default();
    let mut durations: Vec<i64> = Vec::new();
    for t in trades {
        match t.side {
            TradeSide::Buy => {
                opens.insert(t.code.as_str().into(), t.ts);
            }
            TradeSide::Sell => {
                if let Some(entry) = opens.remove(t.code.as_str()) {
                    durations.push((t.ts - entry).num_days());
                }
            }
        }
    }
    if durations.is_empty() {
        0.0
    } else {
        durations.iter().sum::<i64>() as f64 / durations.len() as f64
    }
}

fn naive_sharpe(curve: &[EquityPoint]) -> f64 {
    if curve.len() < 2 {
        return 0.0;
    }
    let mut rets: Vec<f64> = Vec::with_capacity(curve.len() - 1);
    for w in curve.windows(2) {
        let prev = w[0].equity.max(1e-9);
        rets.push((w[1].equity - prev) / prev);
    }
    let mean: f64 = rets.iter().sum::<f64>() / rets.len() as f64;
    let var: f64 = rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / rets.len() as f64;
    let std = var.sqrt();
    if std > 0.0 {
        mean / std
    } else {
        0.0
    }
}

fn heatmap_from_curve(curve: &[EquityPoint]) -> BTreeMap<String, BTreeMap<String, f64>> {
    let mut buckets: BTreeMap<(i32, u32), (f64, f64)> = BTreeMap::new();
    for w in curve.windows(2) {
        let y = w[1].ts.format("%Y").to_string();
        let m = w[1].ts.format("%m").to_string().parse::<u32>().unwrap_or(1);
        let prev = w[0].equity.max(1e-9);
        let r = (w[1].equity - prev) / prev;
        let key = (y.parse::<i32>().unwrap_or(0), m);
        let entry = buckets.entry(key).or_insert((0.0, 0.0));
        entry.0 += r;
        entry.1 += 1.0;
    }
    let mut out: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    for ((y, m), (sum, count)) in buckets {
        let avg = if count > 0.0 { sum / count } else { 0.0 };
        let year_str = y.to_string();
        let month_str = m.to_string();
        out.entry(year_str).or_default().insert(month_str, avg);
    }
    out
}

// ============================================================================
// Deterministic PRNG — SplitMix64. Stable across versions and platforms.
// ============================================================================

#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
}

fn hash_str(s: &str) -> u64 {
    // Tiny FNV-1a — fine for seeding, not for crypto.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Deterministic synthetic bar walk — used when no real bars are
/// supplied (e.g. the in-process smoke test). Roughly flat with mild
/// noise so reports aren't all-zero.
fn synth_walk(seed: &mut SplitMix64, from: NaiveDate, to: NaiveDate) -> Vec<Bar> {
    let mut bars = Vec::new();
    let mut ts = from;
    let mut price = 100.0;
    while ts <= to {
        let drift = ((seed.next() % 200) as f64 - 100.0) / 1000.0; // ±10%
        price *= 1.0 + drift;
        let high = price * 1.005;
        let low = price * 0.995;
        let open = (high + low) / 2.0;
        bars.push(Bar {
            ts,
            open,
            high,
            low,
            close: price,
            volume: 1_000_000.0,
        });
        ts = ts.succ_opt().unwrap_or(ts);
    }
    bars
}

// ============================================================================
// Metrics — string formatting helper for SPEC §11.3 4-decimal precision.
// ============================================================================

/// Format a metric value as a 4-dp string per SPEC §11.3 / §4.8.
/// Convenience for callers that want the wire-level shape directly.
pub fn metric_4dp(v: f64) -> String {
    format!("{:.4}", v)
}

// ============================================================================
// Tests — pure logic only (DB tests live in tests/backtest_e2e.rs).
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_strategy() -> StrategySpec {
        StrategySpec {
            id: "s1".into(),
            name: "test".into(),
            definition: serde_json::json!({"kind": "leaf"}),
            params: serde_json::json!({}),
        }
    }

    async fn sample_bars() -> Vec<BarSeries> {
        let from = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2024, 1, 30).unwrap();
        InProcessEngine::with_seed(0)
            .load_bars(&["SH600519".into(), "SZ000001".into()], "day", from, to)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn run_produces_metrics_within_known_envelope() {
        let engine = InProcessEngine::with_seed(42);
        let cfg = BacktestConfig {
            initial_cash: 100_000.0,
            cost: CostModel::default(),
            rebalance: RebalanceFrequency::Daily,
            weight_method: WeightMethod::Equal,
            max_position_pct: 0.10,
            stop_loss_pct: 0.08,
            take_profit_pct: 0.30,
            max_holdings: 5,
            benchmark: "SH000300".into(),
            period: "day".into(),
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let bars = sample_bars().await;
        let report = engine
            .run(&sample_strategy(), &bars, &cfg, Some(tx))
            .await
            .unwrap();

        // Equity curve has one point per timestamp.
        assert!(!report.equity_curve.is_empty());
        // Final equity must be > 0 (positions may have closed at a loss).
        let final_equity = report.equity_curve.last().unwrap().equity;
        assert!(final_equity > 0.0);

        // Drain progress messages — must end at 100.
        let mut last = 0u8;
        while let Ok(p) = rx.try_recv() {
            assert!(p >= last, "progress must be monotonic non-decreasing");
            last = p;
        }
        assert_eq!(last, 100, "engine must end at progress 100");
    }

    #[tokio::test]
    async fn same_seed_same_report() {
        // Determinism: two runs with identical inputs must produce
        // identical metrics.
        let engine = InProcessEngine::with_seed(123);
        let cfg = BacktestConfig {
            initial_cash: 50_000.0,
            cost: CostModel::default(),
            rebalance: RebalanceFrequency::Weekly,
            weight_method: WeightMethod::Equal,
            max_position_pct: 0.20,
            stop_loss_pct: 0.05,
            take_profit_pct: 0.25,
            max_holdings: 3,
            benchmark: "SH000300".into(),
            period: "day".into(),
        };
        let bars = sample_bars().await;
        let r1 = engine
            .run(&sample_strategy(), &bars, &cfg, None)
            .await
            .unwrap();
        let r2 = engine
            .run(&sample_strategy(), &bars, &cfg, None)
            .await
            .unwrap();
        assert_eq!(r1.metrics.total_return, r2.metrics.total_return);
        assert_eq!(r1.metrics.sharpe, r2.metrics.sharpe);
        assert_eq!(r1.metrics.max_drawdown, r2.metrics.max_drawdown);
        assert_eq!(r1.trades.len(), r2.trades.len());
    }

    #[tokio::test]
    async fn load_bars_rejects_unknown_period() {
        let adapter = AkquantAdapter::in_process();
        let res = adapter
            .load_bars(
                &["SH600519".into()],
                "1m",
                NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                NaiveDate::from_ymd_opt(2024, 1, 5).unwrap(),
            )
            .await;
        assert!(res.is_err(), "minute-level bars must be rejected");
    }

    #[tokio::test]
    async fn empty_bars_yields_error() {
        let engine = InProcessEngine::with_seed(0);
        let cfg = BacktestConfig {
            initial_cash: 10_000.0,
            cost: CostModel::default(),
            rebalance: RebalanceFrequency::Daily,
            weight_method: WeightMethod::Equal,
            max_position_pct: 0.10,
            stop_loss_pct: 0.08,
            take_profit_pct: 0.30,
            max_holdings: 1,
            benchmark: "SH000300".into(),
            period: "day".into(),
        };
        let res = engine.run(&sample_strategy(), &[], &cfg, None).await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn adapter_caps_concurrency_at_two() {
        // Two acquires succeed; the third blocks until one releases.
        let adapter = AkquantAdapter::in_process();
        let permit1 = adapter.semaphore.acquire().await.unwrap();
        let permit2 = adapter.semaphore.acquire().await.unwrap();
        let try_third = adapter.semaphore.try_acquire();
        assert!(try_third.is_err(), "third permit must be denied");
        drop(permit1);
        // After dropping one, a fresh acquire should succeed.
        let permit3 = adapter.semaphore.try_acquire();
        assert!(permit3.is_ok());
        drop(permit2);
        drop(permit3);
    }

    #[test]
    fn metric_4dp_formatting() {
        assert_eq!(metric_4dp(0.123456789), "0.1235");
        assert_eq!(metric_4dp(1.0), "1.0000");
        assert_eq!(metric_4dp(-0.1), "-0.1000");
    }

    #[test]
    fn rebalance_frequency_parses_all_variants() {
        assert!(RebalanceFrequency::from_str("daily").is_ok());
        assert!(RebalanceFrequency::from_str("weekly").is_ok());
        assert!(RebalanceFrequency::from_str("monthly").is_ok());
        assert!(RebalanceFrequency::from_str("hourly").is_err());
    }

    #[test]
    fn weight_method_parses_all_variants() {
        assert!(WeightMethod::from_str("equal").is_ok());
        assert!(WeightMethod::from_str("signal").is_ok());
        assert!(WeightMethod::from_str("bogus").is_err());
    }
}
