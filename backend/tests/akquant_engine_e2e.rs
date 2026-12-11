//! The AKQuant engine adapter (方案 §8.3 / §8.4).
//!
//! Run it with an interpreter that has polars **and akquant**:
//!
//!     cd backend
//!     STRATEGY_RUNTIME_PYTHON=/path/to/python-with-akquant \
//!       cargo test --test akquant_engine_e2e -- --ignored --nocapture
//!
//! The default interpreter is python3; override it with
//! STRATEGY_RUNTIME_PYTHON. The engine script is resolved relative to the
//! crate root (cargo runs integration tests there).

use std::collections::BTreeMap;

use stock_pilot::adapters::akquant::AkquantEngine;
use stock_pilot::services::backtest::engine::{
    BacktestEngine, EngineBar, EngineSignal, EngineSpec,
};
use stock_pilot::services::backtest::engine_run;

fn engine() -> AkquantEngine {
    let python = std::env::var("STRATEGY_RUNTIME_PYTHON").unwrap_or_else(|_| "python3".into());
    AkquantEngine::new(python, "strategy_runtime/akquant_engine.py")
}

/// Three instruments over four days. The day-2 open gaps up by 1.0, so the
/// fill price (the **next** bar's open, §8.4.2) is observable.
fn bars() -> Vec<EngineBar> {
    let days = ["2024-01-02", "2024-01-03", "2024-01-04", "2024-01-05"];
    let mut out = Vec::new();
    for (i, date) in days.iter().enumerate() {
        for (symbol, base) in [("600519", 10.0_f64), ("000001", 20.0), ("000002", 30.0)] {
            let close = base + i as f64;
            out.push(EngineBar {
                date: date.to_string(),
                symbol: symbol.to_string(),
                open: close,
                high: close + 0.3,
                low: close - 0.2,
                close,
                volume: 1_000_000.0,
                // Headroom above the limit so an ordinary move is not
                // blocked by the price limit.
                limit_up_price: Some(base * 1.1 + 1.0),
                limit_down_price: Some(base * 0.9 - 1.0),
            });
        }
    }
    out
}

fn signals() -> Vec<EngineSignal> {
    vec![EngineSignal {
        date: "2024-01-02".to_string(),
        scores: BTreeMap::from([("600519".to_string(), 90.0), ("000001".to_string(), 50.0)]),
        exits: Vec::new(),
    }]
}

/// The engine must answer with real orders — the in-process simulator's
/// synthetic random walk is gone from this path.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn the_engine_matches_on_the_real_kernel() {
    let outcome = engine()
        .run(&bars(), &signals(), &EngineSpec::default())
        .await
        .expect("the engine must run");
    assert!(!outcome.orders.is_empty(), "必须有订单");
    assert!(!outcome.equity_curve.is_empty(), "必须有净值曲线");
    assert_eq!(outcome.engine_version, "akquant/0.4.13");
}

/// The candidate set decides what is bought — `top_n` names, the best
/// scores first.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn the_candidate_set_decides_what_is_bought() {
    let spec = EngineSpec {
        top_n: 1,
        ..EngineSpec::default()
    };
    let outcome = engine()
        .run(&bars(), &signals(), &spec)
        .await
        .expect("the engine must run");
    let bought: Vec<&str> = outcome
        .orders
        .iter()
        .filter(|o| o.side == "buy" && o.filled_quantity.unwrap_or(0.0) > 0.0)
        .filter_map(|o| o.symbol.as_deref())
        .collect();
    assert_eq!(bought, vec!["600519"], "top_n=1 时只应买分数最高的那只");
}

/// The price-limit columns are **prices** — a buy at the limit-up price is
/// refused in `strict` mode (§8.3.1). If the boolean columns ever leaked
/// into the panel, this test would fail (the order would fill).
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn a_buy_at_the_limit_up_price_is_refused() {
    let mut rows = bars();
    for bar in rows.iter_mut().filter(|b| b.symbol == "600519") {
        bar.limit_up_price = Some(bar.close);
    }
    let outcome = engine()
        .run(&rows, &signals(), &EngineSpec::default())
        .await
        .expect("the engine must run");
    // Only the instrument whose limit we raised is under test — the other
    // candidates trade normally.
    let bought = outcome
        .orders
        .iter()
        .filter(|o| o.symbol.as_deref() == Some("600519"))
        .filter(|o| o.side == "buy" && o.filled_quantity.unwrap_or(0.0) > 0.0)
        .count();
    assert_eq!(bought, 0, "触及涨停价时不该成交");
}

/// A missing engine must fail loudly — an empty report would read as
/// "the strategy did not trade"（§7.2 的「失败不许降级」）。
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn a_missing_interpreter_fails_loudly() {
    let engine = AkquantEngine::new("/nonexistent/python", "strategy_runtime/akquant_engine.py");
    let err = engine
        .run(&bars(), &signals(), &EngineSpec::default())
        .await
        .expect_err("must fail");
    assert_eq!(err.code(), "upstream.strategy_runtime");
}

/// The engine's own metrics come back for the cross-check（§8.5）—— and
/// their **units** are AKQuant's: `max_drawdown` is a fraction.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn the_engine_reports_its_own_metrics_for_the_cross_check() {
    let outcome = engine()
        .run(&bars(), &signals(), &EngineSpec::default())
        .await
        .expect("the engine must run");
    let metrics = &outcome.akquant_metrics;
    assert!(metrics.contains_key("total_return_pct"));
    assert!(metrics.contains_key("max_drawdown"));
    let drawdown = metrics
        .get("max_drawdown")
        .copied()
        .flatten()
        .unwrap_or(0.0);
    assert!(
        (0.0..=1.0).contains(&drawdown),
        "回撤是小数不是百分数: {drawdown}"
    );
}

/// The whole path: the engine runs, the report is built, and the metrics
/// are **recomputed on the Rust side** and cross-checked against the
/// engine's own numbers（§8.5）。
#[tokio::test]
#[ignore = "needs a Python interpreter with polars and akquant"]
async fn the_engine_feeds_the_report_with_the_rust_side_metrics() {
    // ★ The boards argument —— the industry board of every instrument
    //   (§8.5 的行业暴露)。空表 = 没有行业归属，暴露自然是空的。
    let boards: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let run = engine_run::run(
        &engine(),
        &bars(),
        &signals(),
        &EngineSpec::default(),
        &boards,
    )
    .await
    .expect("the engine must run");

    // The report's metrics are the Rust side's — recomputed from the
    // equity curve, not copied from the engine.
    assert!(!run.report.equity_curve.is_empty());
    assert!(!run.report.trades.is_empty());
    assert_eq!(run.engine_version, "akquant/0.4.13");

    // The cross-check: the two sides agree on the total return.
    let engine_return = run
        .engine_metrics
        .get("total_return_pct")
        .copied()
        .flatten()
        .expect("the engine must report the total return");
    let ours = run.report.metrics.total_return * 100.0;
    assert!(
        (ours - engine_return).abs() < 1e-2,
        "两侧的总收益应一致: ours {ours} engine {engine_return}"
    );
    assert!(
        run.mismatches.is_empty(),
        "指标交叉校验有差异: {:?}",
        run.mismatches
    );
}
