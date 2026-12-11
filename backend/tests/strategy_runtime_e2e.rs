//! The end-to-end contract between the Rust engine and the Python runtime
//! (方案 §7.9.7).
//!
//! Run it with an interpreter that has polars:
//!
//!     cd backend
//!     STRATEGY_RUNTIME_PYTHON=/path/to/python-with-polars cargo test --test strategy_runtime_e2e -- --ignored --nocapture
//!
//! The default interpreter is python3; override it with
//! STRATEGY_RUNTIME_PYTHON. The runtime script is resolved relative to the
//! crate root (cargo runs integration tests there).

use std::collections::BTreeMap;

use stock_pilot::adapters::strategy_runtime::{
    MaskOutcome, MaskRequest, StrategyRuntime, SubprocessRuntime,
};

/// The strategy under test — the same shape as the built-in ones.
const STRATEGY: &str = r#"
import polars as pl

META = {
    "id": "hello",
    "name": "hello",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [],
    "scoring": {"rsi14": 1.0},
}

EXECUTION_BACKEND = "polars_expr"
REQUIRED_FEATURES = {"rsi14"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    return pl.col("rsi14") > 50
"#;

fn runtime() -> SubprocessRuntime {
    let python = std::env::var("STRATEGY_RUNTIME_PYTHON").unwrap_or_else(|_| "python3".into());
    SubprocessRuntime::new(python, "strategy_runtime/runtime.py")
}

/// The daily mask must be true on **more than one day** — the M4 gate
/// (方案 §13): a mask that is only ever true once degenerates the backtest
/// into a straight line.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars"]
async fn the_runtime_answers_a_daily_mask() {
    let mut columns: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    columns.insert(
        "rsi14".to_string(),
        vec![
            Some(40.0), // 600519 day 1
            Some(60.0), // 600519 day 2 -> hit
            Some(70.0), // 600519 day 3 -> hit
            Some(30.0), // 600519 day 4
            Some(40.0), // 000001 day 1
            Some(45.0), // 000001 day 2
            Some(42.0), // 000001 day 3
            Some(41.0), // 000001 day 4
        ],
    );
    let request = MaskRequest {
        code: STRATEGY.to_string(),
        params: BTreeMap::new(),
        symbols: (0..8).map(|i| format!("row-{i}")).collect(),
        columns,
        // The panel is date/symbol/<column> (§7.2) — the date is an
        // engine-provided column.
        dates: (0..8).map(|i| format!("2024-01-{:02}", i + 1)).collect(),
        entry: "filter".to_string(),
        exit: None,
    };

    let outcome: MaskOutcome = runtime().evaluate(&request).await.expect("evaluate");
    assert_eq!(outcome.entry_mask.len(), 8);
    assert_eq!(
        outcome.entry_mask,
        vec![false, true, true, false, false, false, false, false]
    );
    let true_days = outcome.entry_mask.iter().filter(|hit| **hit).count();
    assert!(
        true_days > 1,
        "the daily mask must be true on more than one day (got {true_days})"
    );
}

/// A strategy that refuses must surface its reason — never an empty mask.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars"]
async fn a_refused_strategy_surfaces_the_reason() {
    let request = MaskRequest {
        code: "import os\n\ndef filter(df, params):\n    return df\n".to_string(),
        params: BTreeMap::new(),
        symbols: vec!["row-0".to_string()],
        columns: BTreeMap::new(),
        dates: vec!["2024-01-01".to_string()],
        entry: "filter".to_string(),
        exit: None,
    };
    let error = runtime().evaluate(&request).await.expect_err("must fail");
    assert_eq!(error.code(), "upstream.strategy_runtime");
    assert!(
        error.to_string().contains("E_STRATEGY_IMPORT"),
        "the reason must reach the caller: {error}"
    );
}
