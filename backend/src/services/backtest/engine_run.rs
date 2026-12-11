//! 跑一次回测 —— 把 AKQuant 引擎的答案变成回测报告（方案 §8.4 / §8.5）。
//!
//! ★ **职责边界**（§8.4.1）：
//!
//! | 职责 | 归谁 |
//! | :--- | :--- |
//! | 候选集合（谁该买） | Rust 侧（`score_panel`，唯一打分内核） |
//! | 候选集合 → 订单 | 引擎侧的胶水策略（`rebalance_to_topn`） |
//! | 撮合 / T+1 / 涨跌停 / 费用 / 滑点 | **AKQuant** |
//! | 指标 | **Rust 侧复算**（`metrics.rs`），引擎的数只作交叉校验 |
//!
//! ★ **指标以 Rust 侧为准**（§8.5）：口径由我们定死，引擎的数只用来
//!   「交叉校验」—— 两边差得远说明其中一边出了问题，值得报警。

use std::collections::{BTreeMap, HashMap};

use crate::error::AppResult;

use super::engine::{BacktestEngine, EngineBar, EngineOutcome, EngineSignal, EngineSpec};
use super::metrics;
use super::types::{
    BacktestMetrics, BacktestReport, EquityPoint, HoldingsSummary, TradeRow, TradeSide,
};

/// The outcome of one engine run — the report plus the cross-check.
#[derive(Debug, Clone)]
pub struct EngineRun {
    /// The report — the metrics are the **Rust-side** ones.
    pub report: BacktestReport,
    /// The engine's own metrics (for the audit trail).
    pub engine_metrics: BTreeMap<String, Option<f64>>,
    /// The metrics where the two sides disagree.
    pub mismatches: Vec<metrics::MetricMismatch>,
    /// The metrics that were **not** compared (and why).
    pub skipped: Vec<String>,
    /// The engine version — part of the evidence chain (§8.7).
    pub engine_version: String,
}

/// Run the engine and build the report.
pub async fn run(
    engine: &dyn BacktestEngine,
    bars: &[EngineBar],
    signals: &[EngineSignal],
    spec: &EngineSpec,
    boards: &HashMap<String, String>,
) -> AppResult<EngineRun> {
    let outcome = engine.run(bars, signals, spec).await?;
    Ok(from_outcome(outcome, spec, boards))
}

/// Build the report from the engine's answer — a **pure function**.
///
/// ★ The metrics are recomputed here from the equity curve and the trades
///   (`metrics::recompute`); the engine's own numbers are kept aside for the
///   cross-check. The engine's `annualized` and `sharpe` are **not** compared
///   — the definitions differ by construction (the engine annualises the
///   daily-return series, we annualise the endpoints).
pub fn from_outcome(
    outcome: EngineOutcome,
    spec: &EngineSpec,
    boards: &HashMap<String, String>,
) -> EngineRun {
    let equity_curve = to_equity_points(&outcome.equity_curve);
    let trades = to_trade_rows(&outcome.trades, &outcome.orders);
    let rust_metrics = metrics::recompute(&equity_curve, &trades);
    // The monthly heat map and the holdings summary are computed **before**
    // the report moves the curve in.
    let heatmap = metrics::monthly_returns(&equity_curve, spec.initial_cash);
    let by_industry = metrics::by_industry(&trades, boards);
    let by_holding_days = metrics::holding_days(&trades);

    let (mismatches, skipped) = metrics::cross_check(
        &rust_metrics,
        &outcome.akquant_metrics,
        metrics::CROSS_CHECK_TOLERANCE,
    );

    EngineRun {
        report: BacktestReport {
            metrics: rust_metrics,
            equity_curve,
            // ★ The three shells that used to be empty: the monthly heat
            //   map (from the equity curve), the holding-day histogram and
            //   the industry exposure (from the trades).
            holdings_summary: HoldingsSummary {
                by_industry,
                by_holding_days,
                // ★ 「分标的」与「因子归因」在 worker 里补（它们需要面板
                //   与候选矩阵，引擎这边没有）—— 引擎只管撮合。
                by_symbol: Vec::new(),
            },
            trades,
            heatmap,
            // ★ 因子归因由 worker 用面板算（§3.8）—— 引擎这边没有面板。
            attribution: None,
        },
        engine_metrics: outcome.akquant_metrics,
        mismatches,
        skipped,
        engine_version: outcome.engine_version,
    }
}

/// The engine's equity points — the timestamps are Unix seconds.
fn to_equity_points(points: &[super::engine::EngineEquityPoint]) -> Vec<EquityPoint> {
    points
        .iter()
        .map(|point| EquityPoint {
            ts: point
                .ts
                .map(|seconds| {
                    chrono::DateTime::from_timestamp(seconds as i64, 0)
                        .map(|dt| dt.date_naive())
                        .unwrap_or_default()
                })
                .unwrap_or_default(),
            equity: point.equity.unwrap_or(0.0),
            benchmark: 0.0,
        })
        .collect()
}

/// The engine's closed trades — the report's trade rows.
///
/// ★ The engine reports **round trips**（entry + exit）；the report's rows
///   are **per side**（a buy row and a sell row）。The pairing is done
///   here so the metrics can count the closed trades.
fn to_trade_rows(
    trades: &[super::engine::EngineTrade],
    orders: &[super::engine::EngineOrder],
) -> Vec<TradeRow> {
    let mut out: Vec<TradeRow> = Vec::new();
    for order in orders {
        let side = match order.side.as_str() {
            "buy" => TradeSide::Buy,
            "sell" => TradeSide::Sell,
            _ => continue,
        };
        // ★ **没成交的单不是成交** —— 只认真的成交了的部分。
        //   引擎会把「挂出去但没成交」的委托也报回来（最后一天下的单
        //   没有下一根 bar 可成交），把它们算成成交行，报告里就会出现
        //   价格 0、数量 0 的「成交」—— 那是**假成交**，会让胜率、
        //   持仓天数与因子归因都数进一笔根本没发生的交易。
        let filled = order.filled_quantity.unwrap_or(0.0);
        if filled <= 0.0 {
            continue;
        }
        out.push(TradeRow {
            ts: order
                .updated_at
                .and_then(|ns| chrono::DateTime::from_timestamp(ns / 1_000_000_000, 0))
                .map(|dt| dt.date_naive())
                .unwrap_or_default(),
            code: order.symbol.clone().unwrap_or_default(),
            side,
            price: order.price.unwrap_or(0.0),
            qty: filled.max(0.0) as u32,
            pnl: 0.0,
            commission: order.commission.unwrap_or(0.0),
            exit_reason: if side == TradeSide::Sell {
                exit_reason_of(&order.tag).to_string()
            } else {
                String::new()
            },
        });
    }
    // The round trips carry the realised P&L — fold it onto the sell rows
    // so the win rate has something to read.
    for trade in trades {
        let Some(code) = trade.symbol.as_deref() else {
            continue;
        };
        if let Some(row) = out
            .iter_mut()
            .rev()
            .find(|row| row.side == TradeSide::Sell && row.code == code)
        {
            row.pnl = trade.net_pnl.or(trade.pnl).unwrap_or(0.0);
        }
    }
    out
}

/// The exit reason of a sell order —— 由**订单的 tag** 决定。
///
/// ★ AKQuant 的 `trades` **不带 exit_reason**（实测恒为 null），所以
///   出场原因只能由胶水写在订单上的 tag 承载。**映射表只有这一处**
///   —— 别的模块不许自己认 tag（认错了就是一条假的风控说明）。
pub fn exit_reason_of(tag: &str) -> &'static str {
    match tag {
        "signal" => "Signal",
        "stop_loss" => "StopLoss",
        "take_profit" => "TakeProfit",
        "trailing_stop" => "TrailingStop",
        "max_hold" => "MaxHold",
        _ => "",
    }
}

/// The metrics the engine reported — for the audit trail.
pub fn engine_metrics_of(outcome: &EngineOutcome) -> BTreeMap<String, Option<f64>> {
    outcome.akquant_metrics.clone()
}

/// A short summary of the cross-check — for the notification text.
pub fn cross_check_summary(run: &EngineRun) -> String {
    if run.mismatches.is_empty() {
        return format!("指标交叉校验通过（跳过 {} 项）", run.skipped.len());
    }
    let detail: Vec<String> = run
        .mismatches
        .iter()
        .map(|m| format!("{} 差 {:e}", m.name, m.diff))
        .collect();
    format!("指标交叉校验有差异: {}", detail.join(", "))
}

/// The metrics of a run — the report's metrics.
pub fn metrics_of(run: &EngineRun) -> BacktestMetrics {
    run.report.metrics.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::backtest::engine::{EngineEquityPoint, EngineOrder, EngineTrade};

    fn outcome() -> EngineOutcome {
        EngineOutcome {
            ok: true,
            trades: vec![EngineTrade {
                symbol: Some("600519".to_string()),
                entry_price: Some(10.0),
                exit_price: Some(12.0),
                quantity: Some(100.0),
                pnl: Some(200.0),
                net_pnl: Some(190.0),
                commission: Some(10.0),
                exit_reason: Some("signal".to_string()),
                duration_bars: Some(3.0),
            }],
            orders: vec![
                EngineOrder {
                    symbol: Some("600519".to_string()),
                    side: "buy".to_string(),
                    quantity: Some(100.0),
                    filled_quantity: Some(100.0),
                    price: Some(10.0),
                    commission: Some(10.0),
                    status: "filled".to_string(),
                    reject_reason: String::new(),
                    tag: String::new(),
                    created_at: None,
                    updated_at: None,
                },
                EngineOrder {
                    symbol: Some("600519".to_string()),
                    side: "sell".to_string(),
                    quantity: Some(100.0),
                    filled_quantity: Some(100.0),
                    price: Some(12.0),
                    commission: Some(10.0),
                    status: "filled".to_string(),
                    reject_reason: String::new(),
                    tag: String::new(),
                    created_at: None,
                    updated_at: None,
                },
            ],
            equity_curve: vec![
                EngineEquityPoint {
                    ts: Some(1_704_153_600.0),
                    equity: Some(1000.0),
                },
                EngineEquityPoint {
                    ts: Some(1_704_240_000.0),
                    equity: Some(1200.0),
                },
            ],
            akquant_metrics: BTreeMap::from([
                ("total_return_pct".to_string(), Some(20.0)),
                ("max_drawdown".to_string(), Some(0.0)),
            ]),
            engine_version: "akquant/0.4.13".to_string(),
        }
    }

    #[test]
    fn the_report_carries_the_rust_side_metrics() {
        let run = from_outcome(outcome(), &EngineSpec::default(), &HashMap::new());
        assert!((run.report.metrics.total_return - 0.2).abs() < 1e-12);
        assert_eq!(run.report.metrics.trade_count, 1);
        assert_eq!(run.report.metrics.win_rate, 1.0);
        assert_eq!(run.engine_version, "akquant/0.4.13");
    }

    #[test]
    fn the_engine_metrics_are_cross_checked_not_copied() {
        let run = from_outcome(outcome(), &EngineSpec::default(), &HashMap::new());
        // 20% on both sides -> no difference.
        assert!(run.mismatches.is_empty(), "{:?}", run.mismatches);
        assert!(cross_check_summary(&run).contains("通过"));
    }

    #[test]
    fn a_real_difference_is_reported() {
        let mut outcome = outcome();
        outcome
            .akquant_metrics
            .insert("total_return_pct".to_string(), Some(25.0));
        let run = from_outcome(outcome, &EngineSpec::default(), &HashMap::new());
        assert_eq!(run.mismatches.len(), 1);
        assert!(cross_check_summary(&run).contains("差异"));
    }

    #[test]
    fn the_trade_rows_carry_the_realised_pnl() {
        let run = from_outcome(outcome(), &EngineSpec::default(), &HashMap::new());
        let sell = run
            .report
            .trades
            .iter()
            .find(|t| t.side == TradeSide::Sell)
            .expect("a sell row");
        assert_eq!(sell.pnl, 190.0, "净盈亏应落在卖出行上");
    }

    #[test]
    fn the_exit_reason_comes_from_the_order_tag() {
        // ★ AKQuant 的 trades **不带 exit_reason**（实测恒 null），
        //   所以出场原因只能由**订单的 tag** 承载（§8.2 的取值域）。
        assert_eq!(exit_reason_of("stop_loss"), "StopLoss");
        assert_eq!(exit_reason_of("take_profit"), "TakeProfit");
        assert_eq!(exit_reason_of("trailing_stop"), "TrailingStop");
        assert_eq!(exit_reason_of("max_hold"), "MaxHold");
        assert_eq!(exit_reason_of("signal"), "Signal");
        assert_eq!(exit_reason_of("something-else"), "");
    }

    #[test]
    fn the_sell_row_carries_the_exit_reason() {
        let mut outcome = outcome();
        outcome.orders[1].tag = "stop_loss".to_string();
        let run = from_outcome(outcome, &EngineSpec::default(), &HashMap::new());
        let sell = run
            .report
            .trades
            .iter()
            .find(|t| t.side == TradeSide::Sell)
            .expect("a sell row");
        assert_eq!(sell.exit_reason, "StopLoss");

        // The buy rows carry no exit reason — they are entries.
        let buy = run
            .report
            .trades
            .iter()
            .find(|t| t.side == TradeSide::Buy)
            .expect("a buy row");
        assert_eq!(buy.exit_reason, "");
    }
}
