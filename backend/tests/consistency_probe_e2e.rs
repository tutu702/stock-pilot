//! The cross-host consistency probe (方案 §7.2 第五条 / §12.1).
//!
//! Run it with an interpreter that has polars:
//!
//!     cd backend
//!     STRATEGY_RUNTIME_PYTHON=/path/to/python-with-polars \
//!       cargo test --test consistency_probe_e2e -- --ignored --nocapture
//!
//! The default interpreter is python3; override it with
//! STRATEGY_RUNTIME_PYTHON. The runtime script is resolved relative to the
//! crate root (cargo runs integration tests there).

use stock_pilot::adapters::strategy_runtime::SubprocessRuntime;

fn runtime() -> SubprocessRuntime {
    let python = std::env::var("STRATEGY_RUNTIME_PYTHON").unwrap_or_else(|_| "python3".into());
    SubprocessRuntime::new(python, "strategy_runtime/runtime.py")
}

/// The two Polars implementations must agree element-wise (tolerance 1e-9)
/// on the operators that are most likely to drift.
#[tokio::test]
#[ignore = "needs a Python interpreter with polars"]
async fn the_two_hosts_agree_on_the_probe_columns() {
    let report = stock_pilot::services::factor::consistency::run(&runtime())
        .await
        .expect("the probe must run");

    assert!(
        report.ok,
        "跨宿主不一致: {} — {:?}",
        report.detail(),
        report.cases.iter().filter(|c| !c.ok).collect::<Vec<_>>()
    );
    assert_eq!(report.cases.len(), 7);
    assert!(!report.python_polars_version.is_empty());
    assert!(!report.rust_polars_version.is_empty());
    assert!(report.rows > 0);
}

/// A runtime that is not configured must fail loudly — "could not check"
/// must never read as "checked and passed".
#[tokio::test]
#[ignore = "needs a Python interpreter with polars"]
async fn a_missing_interpreter_fails_loudly() {
    let runtime = SubprocessRuntime::new("/nonexistent/python", "strategy_runtime/runtime.py");
    let err = stock_pilot::services::factor::consistency::run(&runtime)
        .await
        .expect_err("must fail");
    assert_eq!(err.code(), "upstream.strategy_runtime");
}
