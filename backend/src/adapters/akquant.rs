//! The AKQuant backtest engine adapter — 方案 §8.3 / §8.4.
//!
//! ★ **为什么是 sidecar 而不是 Rust crate**：`akquant` 的 `Cargo.toml`
//!   里 `[lib] crate-type = ["cdylib", "rlib"]`，但 `src/lib.rs` 里的
//!   `mod engine;` 是**私有模块** —— 事件循环不对外暴露，公开的只是
//!   pyo3 绑定。也就是说 **AKQuant 的引擎只能通过 Python API 驱动**。
//!   所以 Rust 侧不直接调它，而是把面板与候选集合交给 sidecar
//!   （`backend/strategy_runtime/akquant_engine.py`），由 sidecar 跑
//!   AKQuant 并把成交回传。
//!
//! ★ **契约在业务层**：引擎契约 [`BacktestEngine`] 定义在
//!   `services/backtest/engine.rs`（§8.1）—— 契约的所有者是业务层，
//!   `adapters/` 只放外部依赖的实现。本文件是它当前的**唯一实现**
//!   （内置 Rust 撮合内核 `InProcessEngine` 已按 §8.1 删除：它合成的是
//!   **随机游走**，不是行情，留着只会让人误以为回测跑的是真数据）。
//!
//! ★ **失败不许降级**（§7.2 第三条）：解释器缺失 / 脚本不存在 /
//!   超时 / 响应无法解析 / 引擎报告失败 —— 一律
//!   `AppError::UpstreamStrategyRuntime`（HTTP 502），**绝不**返回
//!   一个空报告。空报告等于告诉用户「没信号」，那是假的。

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::error::{AppError, AppResult};
use crate::services::backtest::engine::{
    BacktestEngine, EngineBar, EngineOutcome, EngineSignal, EngineSpec,
};

/// The default hard timeout for one engine run.
pub const DEFAULT_ENGINE_TIMEOUT: Duration = Duration::from_secs(300);

/// The AKQuant engine — a client of the Python sidecar.
#[derive(Debug, Clone)]
pub struct AkquantEngine {
    python: PathBuf,
    script: PathBuf,
    timeout: Duration,
}

impl AkquantEngine {
    /// Build the engine from the interpreter and the sidecar script.
    pub fn new(python: impl Into<PathBuf>, script: impl Into<PathBuf>) -> Self {
        Self {
            python: python.into(),
            script: script.into(),
            timeout: DEFAULT_ENGINE_TIMEOUT,
        }
    }

    /// Override the hard timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The interpreter the sidecar runs under.
    pub fn python(&self) -> &PathBuf {
        &self.python
    }

    /// The sidecar script.
    pub fn script(&self) -> &PathBuf {
        &self.script
    }

    /// Run one backtest — the request protocol of the sidecar.
    async fn call(
        &self,
        bars: &[EngineBar],
        signals: &[EngineSignal],
        spec: &EngineSpec,
    ) -> AppResult<EngineOutcome> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "bars": bars,
            "signals": signals,
            "config": spec,
        }))
        .map_err(|e| AppError::Internal(format!("serialize engine request: {e}")))?;

        let mut child = Command::new(&self.python)
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                AppError::UpstreamStrategyRuntime(format!(
                    "无法启动回测引擎 ({}): {e}",
                    self.python.display()
                ))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            let write = async {
                stdin.write_all(&payload).await?;
                stdin.shutdown().await
            };
            tokio::time::timeout(self.timeout, write)
                .await
                .map_err(|_| AppError::UpstreamStrategyRuntime("回测引擎写入超时".to_string()))?
                .map_err(|e| AppError::UpstreamStrategyRuntime(format!("回测引擎写入失败: {e}")))?;
        }

        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                AppError::UpstreamStrategyRuntime(format!(
                    "回测引擎超时（{} 秒）",
                    self.timeout.as_secs()
                ))
            })?
            .map_err(|e| AppError::UpstreamStrategyRuntime(format!("回测引擎异常: {e}")))?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        if stdout.trim().is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(AppError::UpstreamStrategyRuntime(if stderr.is_empty() {
                "回测引擎没有返回结果".to_string()
            } else {
                stderr
            }));
        }

        let outcome: EngineOutcome = serde_json::from_str(&stdout).map_err(|e| {
            AppError::UpstreamStrategyRuntime(format!("回测引擎的响应无法解析: {e}"))
        })?;
        if !outcome.ok {
            return Err(AppError::UpstreamStrategyRuntime(
                "回测引擎报告失败".to_string(),
            ));
        }
        Ok(outcome)
    }
}

#[async_trait]
impl BacktestEngine for AkquantEngine {
    async fn run(
        &self,
        bars: &[EngineBar],
        signals: &[EngineSignal],
        spec: &EngineSpec,
    ) -> AppResult<EngineOutcome> {
        self.call(bars, signals, spec).await
    }
}

/// The engine's answer as plain JSON — the shape the reports table stores.
///
/// ★ 这不是引擎的职责，是**报告层**的：引擎只回答「成交了什么」，
///   「指标是什么」由 Rust 侧复算（§8.5）。
pub fn outcome_to_json(outcome: &EngineOutcome) -> Value {
    serde_json::to_value(outcome).unwrap_or(Value::Null)
}

// ============================================================================
// Tests — the sidecar protocol, no DB and no engine needed.
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;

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

    #[test]
    fn the_engine_keeps_the_configured_interpreter_and_script() {
        let engine = AkquantEngine::new("/usr/bin/python3", "strategy_runtime/akquant_engine.py");
        assert_eq!(engine.python().to_str().unwrap(), "/usr/bin/python3");
        assert_eq!(
            engine.script().to_str().unwrap(),
            "strategy_runtime/akquant_engine.py"
        );
    }

    #[tokio::test]
    async fn a_missing_interpreter_is_a_502_not_an_empty_report() {
        // ★ 「失败不许降级」：引擎跑不起来必须报错，
        //   绝不能返回一份空报告 —— 空报告等于告诉用户「没信号」。
        let engine = AkquantEngine::new(
            "/nonexistent/python-that-is-not-here",
            "strategy_runtime/akquant_engine.py",
        );
        let err = engine
            .run(
                &[bar("2024-01-02", "SH600519")],
                &[],
                &EngineSpec::default(),
            )
            .await
            .expect_err("missing interpreter must fail");
        assert!(
            matches!(err, AppError::UpstreamStrategyRuntime(_)),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_missing_script_is_a_502_not_an_empty_report() {
        let engine = AkquantEngine::new("python3", "/nonexistent/akquant_engine.py");
        let err = engine
            .run(
                &[bar("2024-01-02", "SH600519")],
                &[],
                &EngineSpec::default(),
            )
            .await
            .expect_err("missing script must fail");
        assert!(
            matches!(err, AppError::UpstreamStrategyRuntime(_)),
            "{err:?}"
        );
    }

    #[test]
    fn the_request_carries_the_panel_the_signals_and_the_config() {
        // The sidecar's protocol is `{bars, signals, config}` — the three
        // keys the Python side reads. A rename here is a silent contract
        // break, so the shape is pinned by a test.
        let payload = serde_json::json!({
            "bars": [bar("2024-01-02", "SH600519")],
            "signals": [EngineSignal {
                date: "2024-01-02".to_string(),
                scores: [("SH600519".to_string(), 88.0)].into_iter().collect(),
                exits: Vec::new(),
            }],
            "config": EngineSpec::default(),
        });
        let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["bars", "signals", "config"]);
    }

    #[test]
    fn the_default_spec_pins_every_engine_knob() {
        // ★ §8.3.2「引擎参数一律显式传」：默认值不是契约。
        //   这条断言是「有人改了默认值」的哨兵。
        let spec = EngineSpec::default();
        assert!(spec.enforce_price_limit, "涨跌停必须显式开");
        assert_eq!(spec.price_limit_mode, "strict");
        assert!(spec.t_plus_one, "T+1 必须显式开");
        assert_eq!(spec.lot_size, 100);
        assert_eq!(spec.days_per_year, 252);
        assert_eq!(spec.risk_free_rate, 0.0);
        assert_eq!(spec.timezone, "Asia/Shanghai");
        assert_eq!(spec.min_commission, 5.0);
        assert!(
            spec.slippage.is_object(),
            "滑点必须是 dict（裸数字会抛 TypeError）"
        );
    }

    #[test]
    fn the_default_spec_does_not_liquidate_the_unmentioned_holdings() {
        // ★ §8.11.3 #7 / P7 探针：`true` 会把「持有到出场信号」的
        //   策略变成「每日换仓」，而且**不报错**。
        assert!(!EngineSpec::default().liquidate_unmentioned);
    }
}
