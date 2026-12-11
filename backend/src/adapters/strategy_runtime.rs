//! The strategy runtime adapter — the Python side of the ~.py~ strategy
//! carrier (方案 §7.9).
//!
//! A ~.py~ strategy's entry / exit **mask** is computed by Python: the file
//! declares ~filter(df, params) -> pl.Expr~ and the runtime applies it to
//! the panel the Rust side sends. The Rust side never interprets the
//! strategy's code — it only ships the panel and reads the mask back.
//!
//! # The contract
//!
//! | direction | payload |
//! | :--- | :--- |
//! | Rust → Python | ~{code, params, symbols, columns, entry, exit}~ (JSON) |
//! | Python → Rust | ~{ok, entry_mask, exit_mask, warnings, errors}~ (JSON) |
//!
//! The panel is **columnar** (column → array of values, one row per symbol)
//! — a snapshot of the as-of bar, not the full history.
//!
//! # Failure discipline
//!
//! A runtime failure is **never** downgraded to an empty result (§7.2):
//! the user would believe the strategy ran. Every failure surfaces as
//! ~AppError::UpstreamStrategyRuntime~ (502 ~upstream.strategy_runtime~).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::error::{AppError, AppResult};

/// The default hard timeout for one evaluation (§7.9.2 — the sidecar must
/// not be able to hang a request).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The default Python interpreter.
pub const DEFAULT_PYTHON: &str = "python3";

/// The default runtime script, relative to the backend crate root.
pub const DEFAULT_SCRIPT: &str = "strategy_runtime/runtime.py";

/// What the runtime is asked to evaluate.
#[derive(Debug, Clone, Serialize)]
pub struct MaskRequest {
    /// The ~.py~ source.
    pub code: String,
    /// The effective strategy parameters.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    /// The row order of the panel.
    #[serde(default)]
    pub symbols: Vec<String>,
    /// The panel — one array per column, one value per symbol.
    #[serde(default)]
    pub columns: BTreeMap<String, Vec<Option<f64>>>,
    /// The **trade date** of every panel row (ISO ~YYYY-MM-DD~).
    ///
    /// ★ 面板是 **~date/symbol/<列>~** 的长表（方案 §7.2）—— 日期是
    ///   **引擎提供的列**，不是用户因子：策略要做**截面**运算
    ///   （~rank().over("date")~）就得有它。没有日期列的策略只能做
    ///   逐行运算。
    #[serde(default)]
    pub dates: Vec<String>,
    /// The entry point to evaluate.
    pub entry: String,
    /// The optional exit point.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
}

/// One error the runtime reported.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RuntimeError {
    /// A stable code — ~E_STRATEGY_*~.
    #[serde(default)]
    pub code: String,
    /// The human-readable reason.
    #[serde(default)]
    pub message: String,
}

/// What the runtime answered.
#[derive(Debug, Clone, Deserialize)]
pub struct MaskOutcome {
    /// Whether the evaluation succeeded.
    #[serde(default)]
    pub ok: bool,
    /// The entry mask — one flag per panel row.
    #[serde(default)]
    pub entry_mask: Vec<bool>,
    /// The exit mask, when the strategy declares one.
    #[serde(default)]
    pub exit_mask: Option<Vec<bool>>,
    /// Non-fatal remarks.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The failures.
    #[serde(default)]
    pub errors: Vec<RuntimeError>,
}

/// One probe column the Python side must recompute (方案 §7.2 第五条).
///
/// ★ The vocabulary is **closed** — `op` is one of the five operators the
///   plan names as the most likely to drift between the two Polars
///   implementations. A free-form formula would make the two hosts agree by
///   construction instead of by measurement.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeSpec {
    /// The column's name in the answer.
    pub id: String,
    /// The operator — one of the names in `PROBE_OPS`.
    pub op: String,
    /// The input column.
    pub column: String,
    /// The window length (rolling operators).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<usize>,
    /// The quantile (rolling_quantile).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantile: Option<f64>,
    /// The shift distance (shift).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<i64>,
}

/// The consistency probe request — the Rust host asks the Python side to
/// recompute a batch of columns from the **same inputs**.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeRequest {
    /// The operation — always the consistency probe.
    pub op: ProbeOp,
    /// The instrument of every row.
    pub symbols: Vec<String>,
    /// The date of every row (as an ordinal — the probe only groups by it).
    pub dates: Vec<i64>,
    /// The input columns — one array per column, one value per row.
    pub columns: BTreeMap<String, Vec<Option<f64>>>,
    /// The columns to recompute.
    pub probes: Vec<ProbeSpec>,
}

/// The probe's operation tag — the Python side dispatches on it.
///
/// ★ A dedicated enum rather than a free string: the runtime speaks two
///   protocols (mask evaluation and the probe), and a typo in a tag must
///   not silently land in the wrong one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ProbeOp {
    /// Recompute the probe columns.
    #[serde(rename = "consistency")]
    Consistency,
}

/// What the runtime answered for a probe request.
#[derive(Debug, Clone, Deserialize)]
pub struct ProbeOutcome {
    /// Whether the evaluation succeeded.
    #[serde(default)]
    pub ok: bool,
    /// The recomputed columns — one array per probe.
    #[serde(default)]
    pub columns: BTreeMap<String, Vec<Option<f64>>>,
    /// The Python side's polars version — part of the evidence chain (§7.2).
    #[serde(default)]
    pub polars_version: String,
    /// The failures.
    #[serde(default)]
    pub errors: Vec<RuntimeError>,
}

impl ProbeOutcome {
    /// The error message the runtime reported — for the error envelope.
    pub fn failure_message(&self) -> String {
        if self.errors.is_empty() {
            return "一致性探针运行失败".to_string();
        }
        self.errors
            .iter()
            .map(|e| {
                if e.code.is_empty() {
                    e.message.clone()
                } else {
                    format!("[{}] {}", e.code, e.message)
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

impl MaskOutcome {
    /// The error message the runtime reported — for the error envelope.
    pub fn failure_message(&self) -> String {
        if self.errors.is_empty() {
            return "策略运行失败".to_string();
        }
        self.errors
            .iter()
            .map(|e| {
                if e.code.is_empty() {
                    e.message.clone()
                } else {
                    format!("[{}] {}", e.code, e.message)
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// The runtime contract — the seam between the engine and Python.
#[async_trait]
pub trait StrategyRuntime: Send + Sync {
    /// Evaluate one strategy against one panel.
    async fn evaluate(&self, request: &MaskRequest) -> AppResult<MaskOutcome>;

    /// Recompute a batch of columns on the Python side (方案 §7.2 第五条).
    ///
    /// The answer is only ever used to **compare** the two Polars
    /// implementations — it never feeds a strategy.
    async fn probe(&self, request: &ProbeRequest) -> AppResult<ProbeOutcome>;
}

/// The subprocess runtime — one ~python runtime.py~ per request.
///
/// ★ Why a subprocess and not a shared server: the process is the
///   **sandbox boundary**. A strategy that loops forever is killed with the
///   process; a strategy that allocates too much dies with it; nothing leaks
///   into the backend. The cost is the interpreter start-up (~100ms), which
///   the screener's cache absorbs.
#[derive(Debug, Clone)]
pub struct SubprocessRuntime {
    python: PathBuf,
    script: PathBuf,
    timeout: Duration,
}

impl SubprocessRuntime {
    /// Build a runtime from the interpreter and the script path.
    pub fn new(python: impl Into<PathBuf>, script: impl Into<PathBuf>) -> Self {
        Self {
            python: python.into(),
            script: script.into(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Override the hard timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The script this runtime runs.
    pub fn script(&self) -> &Path {
        &self.script
    }
}

#[async_trait]
impl StrategyRuntime for SubprocessRuntime {
    async fn evaluate(&self, request: &MaskRequest) -> AppResult<MaskOutcome> {
        let payload = serde_json::to_vec(request)
            .map_err(|e| AppError::Internal(format!("serialize mask request: {e}")))?;

        let mut child = Command::new(&self.python)
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                AppError::UpstreamStrategyRuntime(format!(
                    "无法启动策略运行时 ({}): {e}",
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
                .map_err(|_| AppError::UpstreamStrategyRuntime("策略运行时写入超时".to_string()))?
                .map_err(|e| {
                    AppError::UpstreamStrategyRuntime(format!("策略运行时写入失败: {e}"))
                })?;
        }

        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                AppError::UpstreamStrategyRuntime(format!(
                    "策略运行时超时（{} 秒）",
                    self.timeout.as_secs()
                ))
            })?
            .map_err(|e| AppError::UpstreamStrategyRuntime(format!("策略运行时异常: {e}")))?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        if stdout.trim().is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(AppError::UpstreamStrategyRuntime(if stderr.is_empty() {
                "策略运行时没有返回结果".to_string()
            } else {
                stderr
            }));
        }

        let outcome: MaskOutcome = serde_json::from_str(&stdout).map_err(|e| {
            AppError::UpstreamStrategyRuntime(format!("策略运行时的响应无法解析: {e}"))
        })?;

        if !outcome.ok {
            // The runtime refused — surface the reason, never an empty result.
            return Err(AppError::UpstreamStrategyRuntime(outcome.failure_message()));
        }
        Ok(outcome)
    }

    async fn probe(&self, request: &ProbeRequest) -> AppResult<ProbeOutcome> {
        let payload = serde_json::to_vec(request)
            .map_err(|e| AppError::Internal(format!("serialize probe request: {e}")))?;

        let mut child = Command::new(&self.python)
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                AppError::UpstreamStrategyRuntime(format!(
                    "无法启动策略运行时 ({}): {e}",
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
                .map_err(|_| AppError::UpstreamStrategyRuntime("策略运行时写入超时".to_string()))?
                .map_err(|e| {
                    AppError::UpstreamStrategyRuntime(format!("策略运行时写入失败: {e}"))
                })?;
        }

        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                AppError::UpstreamStrategyRuntime(format!(
                    "策略运行时超时（{} 秒）",
                    self.timeout.as_secs()
                ))
            })?
            .map_err(|e| AppError::UpstreamStrategyRuntime(format!("策略运行时异常: {e}")))?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        if stdout.trim().is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(AppError::UpstreamStrategyRuntime(if stderr.is_empty() {
                "策略运行时没有返回结果".to_string()
            } else {
                stderr
            }));
        }

        let outcome: ProbeOutcome = serde_json::from_str(&stdout).map_err(|e| {
            AppError::UpstreamStrategyRuntime(format!("策略运行时的响应无法解析: {e}"))
        })?;

        if !outcome.ok {
            return Err(AppError::UpstreamStrategyRuntime(outcome.failure_message()));
        }
        Ok(outcome)
    }
}

/// A runtime that is **not** configured — every call fails loudly.
///
/// Used by ~AppState::dummy()~ and by deployments that have not enabled the
/// Python sidecar yet.
#[derive(Debug, Clone, Default)]
pub struct DisabledRuntime;

#[async_trait]
impl StrategyRuntime for DisabledRuntime {
    async fn evaluate(&self, _request: &MaskRequest) -> AppResult<MaskOutcome> {
        Err(AppError::UpstreamStrategyRuntime(
            "策略运行时尚未启用（.py 策略无法求值）".to_string(),
        ))
    }

    async fn probe(&self, _request: &ProbeRequest) -> AppResult<ProbeOutcome> {
        Err(AppError::UpstreamStrategyRuntime(
            "策略运行时尚未启用（无法做跨宿主一致性校验）".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> MaskRequest {
        let mut columns = BTreeMap::new();
        columns.insert("close".to_string(), vec![Some(1.0), Some(2.0)]);
        MaskRequest {
            code: "def filter(df, params):\n    return df\n".to_string(),
            params: BTreeMap::new(),
            symbols: vec!["SH600519".to_string(), "SZ000001".to_string()],
            columns,
            dates: vec!["2024-01-02".to_string(), "2024-01-02".to_string()],
            entry: "filter".to_string(),
            exit: None,
        }
    }

    #[tokio::test]
    async fn a_missing_interpreter_fails_loudly() {
        let runtime = SubprocessRuntime::new("/nonexistent/python", "/nonexistent/runtime.py");
        let err = runtime.evaluate(&request()).await.expect_err("must fail");
        assert_eq!(err.code(), "upstream.strategy_runtime");
    }

    #[tokio::test]
    async fn the_disabled_runtime_fails_loudly() {
        let err = DisabledRuntime
            .evaluate(&request())
            .await
            .expect_err("must fail");
        assert_eq!(err.code(), "upstream.strategy_runtime");
    }

    #[tokio::test]
    async fn a_runtime_that_refuses_surfaces_its_reason() {
        // A script that answers {"ok": false, ...} must become a 502 with the
        // reason — never an empty mask.
        let script = std::env::temp_dir().join("stock_pilot_runtime_refuses.py");
        std::fs::write(
            &script,
            "import json,sys\n\
             json.dump({'ok': False, 'errors': [{'code': 'E_STRATEGY_ENTRY', \
             'message': '没有声明 filter()'}]}, sys.stdout)\n",
        )
        .expect("write script");

        let runtime = SubprocessRuntime::new("python3", &script);
        let err = runtime.evaluate(&request()).await.expect_err("must fail");
        assert_eq!(err.code(), "upstream.strategy_runtime");
        assert!(err.to_string().contains("没有声明"));
        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn the_request_payload_omits_an_absent_exit_entry() {
        let payload = serde_json::to_value(request()).expect("serialize");
        assert!(payload.get("exit").is_none());
        assert_eq!(payload["entry"], "filter");
        assert_eq!(payload["symbols"][0], "SH600519");
    }
}
