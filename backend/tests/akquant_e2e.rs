//! The AKQuant adapter — the **sidecar protocol** (方案 §8.3 / §13 M5).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test akquant_e2e -- --ignored --nocapture
//! ```
//!
//! ★ **这些用例以前测的是 `InProcessEngine`** —— 一个合成**随机游走**
//!   的模拟器。方案 §13 的 M5 交付项写死了：删掉它时**不许删测试凑
//!   绿灯**，必须改写成「对 fake sidecar 的协议测试」。这里就是这么改的：
//!   真正被测的是**适配器与 sidecar 之间的协议**（请求形状、响应解析、
//!   失败语义），而不是某个模拟器的数值。
//!
//! ★ 引擎参数、撮合口径与指标交叉校验由 `tests/akquant_engine_e2e.rs`
//!   对着**真引擎**（akquant 0.4.13）测 —— 那才是数值断言该待的地方。

use std::collections::BTreeMap;
use std::path::PathBuf;

use stock_pilot::adapters::akquant::AkquantEngine;
use stock_pilot::error::AppError;
use stock_pilot::services::backtest::engine::{
    BacktestEngine, EngineBar, EngineOutcome, EngineSignal, EngineSpec,
};

/// A temp directory that cleans itself up.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "stock-pilot-fake-sidecar-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn write(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, body).expect("write fake sidecar");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The fake sidecar — it speaks the protocol and answers with a fixed
/// outcome. The request is written to `request.json` next to the script so
/// the test can assert the **request shape**.
const FAKE_SIDECAR: &str = r#"
import json, os, sys

request = json.load(sys.stdin)
with open(os.path.join(os.path.dirname(__file__), "request.json"), "w") as handle:
    json.dump(request, handle)

outcome = {
    "ok": True,
    "trades": [],
    "orders": [],
    "equity_curve": [
        {"ts": 1704153600.0, "equity": 1000000.0},
        {"ts": 1704240000.0, "equity": 1010000.0},
    ],
    "akquant_metrics": {"total_return_pct": 1.0, "max_drawdown": 0.0},
    "engine_version": "fake/1.0",
}
sys.stdout.write(json.dumps(outcome))
"#;

/// The fake sidecar that reports a failure.
const FAILING_SIDECAR: &str = r#"
import json, sys
json.load(sys.stdin)
sys.stdout.write(json.dumps({"ok": False, "errors": ["engine exploded"]}))
"#;

/// The fake sidecar that says nothing at all.
const SILENT_SIDECAR: &str = r#"
import json, sys
json.load(sys.stdin)
"#;

fn bar(date: &str, symbol: &str) -> EngineBar {
    EngineBar {
        date: date.to_string(),
        symbol: symbol.to_string(),
        open: 10.0,
        high: 10.5,
        low: 9.8,
        close: 10.2,
        volume: 1_000_000.0,
        limit_up_price: Some(11.0),
        limit_down_price: Some(9.0),
    }
}

fn signal(date: &str, symbol: &str, score: f64) -> EngineSignal {
    EngineSignal {
        date: date.to_string(),
        scores: BTreeMap::from([(symbol.to_string(), score)]),
        exits: Vec::new(),
    }
}

/// The python interpreter to use — `python3` unless overridden.
fn python() -> String {
    std::env::var("STRATEGY_RUNTIME_PYTHON").unwrap_or_else(|_| "python3".into())
}

#[tokio::test]
async fn the_request_carries_the_panel_the_signals_and_the_config() {
    let dir = TempDir::new("protocol");
    let script = dir.write("sidecar.py", FAKE_SIDECAR);
    let engine = AkquantEngine::new(python(), &script);

    let outcome = engine
        .run(
            &[bar("2024-01-02", "600519")],
            &[signal("2024-01-02", "600519", 88.0)],
            &EngineSpec::default(),
        )
        .await
        .expect("the fake sidecar answers");

    assert!(outcome.ok);
    assert_eq!(outcome.engine_version, "fake/1.0");
    assert_eq!(outcome.equity_curve.len(), 2);

    // The request the sidecar received.
    let request: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.0.join("request.json")).expect("request file"),
    )
    .expect("request json");

    let keys: Vec<&String> = request.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec!["bars", "signals", "config"]);

    // The bars carry the limit **prices** (not the booleans) — the column
    // rename happens on the Python side (§8.3.2), so the Rust side sends
    // the repository's own names.
    let first_bar = &request["bars"][0];
    assert_eq!(first_bar["symbol"], "600519");
    assert_eq!(first_bar["limit_up_price"], 11.0);
    assert_eq!(first_bar["limit_down_price"], 9.0);
    assert!(
        first_bar.get("limit_up").is_none(),
        "the bool column must not leak into the panel"
    );

    // The signals carry the daily candidate sets.
    assert_eq!(request["signals"][0]["date"], "2024-01-02");
    assert_eq!(request["signals"][0]["scores"]["600519"], 88.0);

    // The config is explicit — AKQuant's defaults are not a contract.
    let config = &request["config"];
    assert_eq!(config["enforce_price_limit"], true);
    assert_eq!(config["price_limit_mode"], "strict");
    assert_eq!(config["t_plus_one"], true);
    assert_eq!(config["lot_size"], 100);
    assert_eq!(config["days_per_year"], 252);
    assert_eq!(config["liquidate_unmentioned"], false);
    assert!(
        config["slippage"].is_object(),
        "the slippage must be a dict"
    );
}

#[tokio::test]
async fn a_failing_sidecar_is_a_502_not_an_empty_report() {
    // ★ 「失败不许降级」：引擎报告失败必须报错，
    //   返回一份空报告等于告诉用户「没信号」—— 那是假的。
    let dir = TempDir::new("failing");
    let script = dir.write("sidecar.py", FAILING_SIDECAR);
    let engine = AkquantEngine::new(python(), &script);

    let err = engine
        .run(&[bar("2024-01-02", "600519")], &[], &EngineSpec::default())
        .await
        .expect_err("a failing sidecar must fail");
    assert!(
        matches!(err, AppError::UpstreamStrategyRuntime(_)),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_silent_sidecar_is_a_502_not_an_empty_report() {
    // 空 stdout → 报错（而不是把空当成「零成交」）。
    let dir = TempDir::new("silent");
    let script = dir.write("sidecar.py", SILENT_SIDECAR);
    let engine = AkquantEngine::new(python(), &script);

    let err = engine
        .run(&[bar("2024-01-02", "600519")], &[], &EngineSpec::default())
        .await
        .expect_err("a silent sidecar must fail");
    assert!(
        matches!(err, AppError::UpstreamStrategyRuntime(_)),
        "{err:?}"
    );
}

/// The engine is a **trait** — the business layer owns the contract and
/// any implementation can replace the AKQuant adapter.
#[tokio::test]
async fn the_engine_is_a_trait_the_business_layer_owns() {
    struct CountingEngine {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl BacktestEngine for CountingEngine {
        async fn run(
            &self,
            bars: &[EngineBar],
            signals: &[EngineSignal],
            _spec: &EngineSpec,
        ) -> stock_pilot::error::AppResult<EngineOutcome> {
            self.calls.fetch_add(
                bars.len() + signals.len(),
                std::sync::atomic::Ordering::SeqCst,
            );
            Ok(EngineOutcome {
                ok: true,
                engine_version: "counting/1.0".to_string(),
                ..EngineOutcome::default()
            })
        }
    }

    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let engine: Box<dyn BacktestEngine> = Box::new(CountingEngine {
        calls: calls.clone(),
    });
    let outcome = engine
        .run(
            &[bar("2024-01-02", "600519"), bar("2024-01-03", "600519")],
            &[signal("2024-01-02", "600519", 1.0)],
            &EngineSpec::default(),
        )
        .await
        .expect("run");
    assert_eq!(outcome.engine_version, "counting/1.0");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}
