//! Environment-driven configuration.
//!
//! Loaded once at startup from process env (dev: also `.env`). Subsequent
//! issues read additional config from here — e.g. AI model defaults,
//! backtest engine limits, rate-limit windows.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,

    pub database_url: String,
    pub database_max_connections: u32,

    pub redis_url: String,

    pub jwt_secret: String,
    pub jwt_access_ttl: Duration,
    pub jwt_refresh_ttl: Duration,

    /// 32-byte hex-encoded master key for AES-256-GCM encryption of
    /// user-supplied API keys (settings.ai_config).
    pub encryption_key_hex: String,

    pub cors_allowed_origins: Vec<String>,

    pub tickflow_base_url: Option<String>,
    pub tickflow_api_key: Option<String>,
    /// Optional HTTP(S) proxy for the market-data upstream, e.g.
    /// `http://127.0.0.1:7890`. The tickflow SDK builds its own HTTP
    /// client with no proxy knob, so the adapter exports this into the
    /// process environment before the client is constructed.
    pub tickflow_proxy: Option<String>,

    /// 同花顺扶摇数据源(https://fuyao.aicubes.cn)的 API Key。
    /// 界面配置(加密落库)优先于它 —— 见 services::data_source。
    pub fuyao_api_key: Option<String>,
    /// 扶摇服务地址(私有部署/代理时覆盖)。
    pub fuyao_base_url: Option<String>,
    pub feature_ai: bool,
    pub feature_backtest: bool,
    /// The AI market recap feature (dashboard + report archive).
    pub feature_recap: bool,
    /// Whether the backtest runs the **lookahead audit** (方案 §8.7).
    ///
    /// ★ 审计要重跑**整条链** 7 次（3 截点 × 截断/扰动 + 重复跑），
    ///   所以大区间回测的成本是 7 倍。关掉它时证据链里会记明
    ///   「审计已关闭」—— **不许静默跳过**。
    pub backtest_lookahead_audit: bool,
    /// Directory the strategy documents live in. Each source
    /// (`builtin` / `custom` / `ai` / `composite`) is a subdirectory.
    pub strategy_dir: PathBuf,
    /// Directory the **signal library** lives in (方案 §7.1).
    ///
    /// ★ 内置信号是**文件**（`builtin/*.json`）—— 它们是系统级资产，
    ///   对所有用户可见；用户信号落 `signal_defs` 表，不在这里。
    pub signal_dir: PathBuf,
    /// The Python interpreter the strategy runtime uses (§7.9).
    ///
    /// The runtime is the **sandbox boundary** of the `.py` strategy
    /// carrier: the strategy's mask is computed by Python, so a
    /// `.py`-carrier strategy needs a working interpreter with `polars`.
    pub strategy_runtime_python: String,
    /// The strategy runtime script (relative to the crate root by default).
    pub strategy_runtime_script: PathBuf,
    /// The hard timeout of one strategy evaluation, in seconds.
    pub strategy_runtime_timeout_secs: u64,
    /// The Python interpreter the **backtest engine** uses (§8.3).
    ///
    /// ★ The engine is AKQuant, and its engine core can **only** be driven
    ///   from Python（the `mod engine` inside its crate is private）—— so
    ///   the backtest runs in a Python sidecar too, next to the strategy
    ///   runtime. The interpreter needs `polars` **and** `akquant`.
    pub backtest_engine_python: String,
    /// The backtest engine script (relative to the crate root by default).
    pub backtest_engine_script: PathBuf,
    /// The hard timeout of one backtest run, in seconds.
    pub backtest_engine_timeout_secs: u64,
    /// The **task** budget — how long one backtest may take end to end
    /// (方案 §8.6 第 4 条).
    ///
    /// ★ It covers the **main run** only: the lookahead audit runs
    ///   **outside** this budget (§8.6 第 4 条 —— 正式回测要额外跑 3 次,
    ///   总成本约 4 倍, 900s 很可能不够)。The Python 段另有一层超时
    ///   (BACKTEST_ENGINE_TIMEOUT_SECS).
    pub backtest_task_timeout_secs: u64,

    /// The **interval guard** — how many trading days one backtest may
    /// cover (方案 §8.6 第 3 条 · §9.4 的 `BACKTEST_MAX_TRADING_DAYS`).
    ///
    /// ★ 它和票池上限是**一条联合条件**：单看任何一条都不够 ——
    ///   500 日 × 5200 票 = 260 万格，面板撑不住（§8.6 第 3 条）。
    pub backtest_max_trading_days: usize,

    /// The **universe guard** — how many symbols one backtest may load
    /// (方案 §8.6 第 3 条 · §9.4 的 `BACKTEST_MAX_UNIVERSE`).
    pub backtest_max_universe: usize,

    /// The **panel row cap** — 标的 × 交易日 的格数上限
    /// (方案 §9.4 的 `FACTOR_PANEL_MAX_ROWS`).
    ///
    /// ★ 它必须**自洽**于上面两条：500 日 × 5200 票 = 2,600,000 ——
    ///   护栏比它紧 ⇒ 「允许的最大回测」被自己的护栏拒掉（§8.6 第 3 条）。
    pub factor_panel_max_rows: usize,

    /// The **in-process factor cache budget** in megabytes
    /// (方案 §9.4 的 `FACTOR_CACHE_MB`).
    ///
    /// ★ 上限是**字节**不是条目数：一块 260 万行的面板 ≈ 200MB，
    ///   「8 个条目」这种口径会把进程内存撑爆（§6.7）。
    pub factor_cache_mb: usize,

    /// Whether the **factor warm-up job** runs (方案 §6.7 末段).
    ///
    /// ★ 默认**关闭** —— 预热是**加速器**，不是功能。
    pub factor_warm_enabled: bool,

    /// The warm-up panel's trading-day count (方案 §6.7).
    pub factor_warm_days: usize,

    pub env: String,
}

impl AppConfig {
    /// The Python interpreter to use — **the project venv wins**.
    ///
    /// ★ 策略运行时与回测引擎都需要 Python 依赖（polars / akquant，
    ///   §7.9.6）—— 而**系统 python3 常常没有**它们。于是一跑策略就是
    ///   「策略运行时不可用：No module named 'polars'」，而用户根本不知道
    ///   该做什么。本地开发的正解是 `make backend-venv`（在 `backend/.venv`
    ///   里装依赖），配置**自动认**这个 venv —— 不用每次手动 export。
    ///
    /// ★ 显式的环境变量**永远优先** —— 部署环境（Docker 镜像里 polars 是
    ///   系统装的）走的就是那条路。
    fn resolve_python(env_key: &str, fallback: &str) -> String {
        if let Ok(explicit) = env::var(env_key) {
            if !explicit.trim().is_empty() {
                return explicit;
            }
        }
        // ★ The crate's own directory — `backend/.venv` sits next to it.
        let venv_bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".venv")
            .join("bin");
        Self::python_in_venv(&venv_bin).unwrap_or_else(|| fallback.to_string())
    }

    /// The interpreter inside a venv's `bin` directory, if there is one.
    ///
    /// A **pure** function (the filesystem only) — the choice of
    /// interpreter is a contract, so it gets its own test.
    fn python_in_venv(venv_bin: &Path) -> Option<String> {
        for name in ["python3", "python"] {
            let candidate = venv_bin.join(name);
            if candidate.exists() {
                return Some(candidate.display().to_string());
            }
        }
        None
    }

    /// Load from env, validate, return a frozen view of the configuration.
    pub fn from_env() -> Result<Self> {
        fn s(key: &str) -> Result<String> {
            env::var(key).with_context(|| format!("missing env var: {key}"))
        }
        fn s_opt(key: &str) -> Result<Option<String>> {
            match env::var(key) {
                Ok(v) if !v.trim().is_empty() => Ok(Some(v)),
                _ => Ok(None),
            }
        }
        fn b(key: &str, default: bool) -> Result<bool> {
            match env::var(key) {
                Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
                    "1" | "true" | "yes" | "on" => Ok(true),
                    "0" | "false" | "no" | "off" | "" => Ok(false),
                    other => Err(anyhow!("env {key}: invalid bool {other:?}")),
                },
                Err(_) => Ok(default),
            }
        }

        let host = s("APP_HOST").unwrap_or_else(|_| "0.0.0.0".into());
        let port = s("APP_PORT")?
            .trim()
            .parse::<u16>()
            .context("APP_PORT must be u16")?;
        let database_url = s("DATABASE_URL")?;
        let database_max_connections = s("DATABASE_MAX_CONNECTIONS")
            .unwrap_or_else(|_| "20".into())
            .parse()
            .context("DATABASE_MAX_CONNECTIONS must be u32")?;
        let redis_url = s("REDIS_URL")?;
        let jwt_secret = s("JWT_SECRET")?;
        if jwt_secret.len() < 32 {
            anyhow::bail!("JWT_SECRET must be ≥ 32 chars");
        }
        let jwt_access_ttl = Duration::from_secs(
            s("JWT_ACCESS_TTL_SECONDS")
                .unwrap_or_else(|_| "900".into())
                .parse()
                .context("JWT_ACCESS_TTL_SECONDS must be u64")?,
        );
        let jwt_refresh_ttl = Duration::from_secs(
            s("JWT_REFRESH_TTL_SECONDS")
                .unwrap_or_else(|_| "604800".into())
                .parse()
                .context("JWT_REFRESH_TTL_SECONDS must be u64")?,
        );
        let encryption_key_hex = s("ENCRYPTION_KEY")?;
        if encryption_key_hex.len() != 64 {
            anyhow::bail!("ENCRYPTION_KEY must be 32-byte hex (64 chars)");
        }
        let cors_allowed_origins = s("CORS_ALLOWED_ORIGINS")
            .unwrap_or_else(|_| "http://localhost:5173".into())
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let tickflow_base_url = s_opt("TICKFLOW_BASE_URL")?;
        let tickflow_api_key = s_opt("TICKFLOW_API_KEY")?;
        let tickflow_proxy = s_opt("TICKFLOW_PROXY")?;
        let fuyao_api_key = s_opt("FUYAO_API_KEY")?;
        let fuyao_base_url = s_opt("FUYAO_BASE_URL")?;
        let feature_ai = b("FEATURE_AI", true)?;
        let feature_backtest = b("FEATURE_BACKTEST", true)?;
        let feature_recap = b("FEATURE_RECAP", true)?;
        let backtest_lookahead_audit = b("BACKTEST_LOOKAHEAD_AUDIT", true)?;
        let strategy_dir =
            PathBuf::from(s("STRATEGY_DIR").unwrap_or_else(|_| "data/strategies".to_string()));
        // 信号目录默认与策略目录**平级**（data/strategies ↔ data/signals）——
        // 两者都是「仓库里的资产目录」，放在一起最不容易搞错。
        let signal_dir = PathBuf::from(s("SIGNAL_DIR").unwrap_or_else(|_| {
            strategy_dir
                .parent()
                .map(|p| p.join("signals").to_string_lossy().to_string())
                .unwrap_or_else(|| "data/signals".to_string())
        }));
        // ★ The project venv wins over the system python3 (see
        //   `resolve_python`) —— the runtime needs polars, and the system
        //   interpreter usually does not have it.
        let strategy_runtime_python = Self::resolve_python("STRATEGY_RUNTIME_PYTHON", "python3");
        let strategy_runtime_script = PathBuf::from(
            s("STRATEGY_RUNTIME_SCRIPT")
                .unwrap_or_else(|_| "strategy_runtime/runtime.py".to_string()),
        );
        let strategy_runtime_timeout_secs = s("STRATEGY_RUNTIME_TIMEOUT_SECS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(30)
            .max(1);
        let backtest_engine_python = match env::var("BACKTEST_ENGINE_PYTHON") {
            Ok(explicit) if !explicit.trim().is_empty() => explicit,
            _ => strategy_runtime_python.clone(),
        };
        let backtest_engine_script = PathBuf::from(
            s("BACKTEST_ENGINE_SCRIPT")
                .unwrap_or_else(|_| "strategy_runtime/akquant_engine.py".to_string()),
        );
        let backtest_engine_timeout_secs = s("BACKTEST_ENGINE_TIMEOUT_SECS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(300)
            .max(1);
        let backtest_task_timeout_secs = s("BACKTEST_TASK_TIMEOUT_SECS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(900)
            .max(1);
        // ★ 资源闸的三条护栏（方案 §8.6 第 3 条）—— 默认值与 §9.4 一致，
        //   且**互相自洽**：500 日 × 5200 票 = 2,600,000 = 面板行数上限。
        let backtest_max_trading_days = s("BACKTEST_MAX_TRADING_DAYS")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(500)
            .max(1);
        let backtest_max_universe = s("BACKTEST_MAX_UNIVERSE")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(5_200)
            .max(1);
        let factor_panel_max_rows = s("FACTOR_PANEL_MAX_ROWS")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(2_600_000)
            .max(1);
        let factor_cache_mb = s("FACTOR_CACHE_MB")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(256)
            .max(1);
        let factor_warm_enabled = s("FACTOR_WARM_ENABLED")
            .ok()
            .map(|raw| raw.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let factor_warm_days = s("FACTOR_WARM_DAYS")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(180)
            .max(1);
        let env = s("APP_ENV").unwrap_or_else(|_| "development".into());

        Ok(Self {
            host,
            port,
            database_url,
            database_max_connections,
            redis_url,
            jwt_secret,
            jwt_access_ttl,
            jwt_refresh_ttl,
            encryption_key_hex,
            cors_allowed_origins,
            tickflow_base_url,
            tickflow_api_key,
            tickflow_proxy,
            fuyao_api_key,
            fuyao_base_url,
            feature_ai,
            feature_backtest,
            feature_recap,
            backtest_lookahead_audit,
            strategy_dir,
            signal_dir,
            strategy_runtime_python,
            strategy_runtime_script,
            strategy_runtime_timeout_secs,
            backtest_engine_python,
            backtest_engine_script,
            backtest_engine_timeout_secs,
            backtest_task_timeout_secs,
            backtest_max_trading_days,
            backtest_max_universe,
            factor_panel_max_rows,
            factor_cache_mb,
            factor_warm_enabled,
            factor_warm_days,
            env,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_jwt_secret() {
        std::env::set_var("APP_PORT", "8080");
        std::env::set_var("DATABASE_URL", "postgres://x");
        std::env::set_var("REDIS_URL", "redis://x");
        std::env::set_var("JWT_SECRET", "short");
        std::env::set_var(
            "ENCRYPTION_KEY",
            "0000000000000000000000000000000000000000000000000000000000000000",
        );
        assert!(AppConfig::from_env().is_err());
    }

    #[test]
    fn rejects_malformed_encryption_key() {
        std::env::set_var("APP_PORT", "8080");
        std::env::set_var("DATABASE_URL", "postgres://x");
        std::env::set_var("REDIS_URL", "redis://x");
        std::env::set_var("JWT_SECRET", "this-is-long-enough-to-pass-32chars");
        std::env::set_var("ENCRYPTION_KEY", "tooshort");
        assert!(AppConfig::from_env().is_err());
    }

    /// ★ 解释器的选择是**契约**：策略运行时需要 polars，而系统 python3
    ///   常常没有它 —— 于是用户看到的是「No module named 'polars'」，
    ///   却不知道该做什么。认 `backend/.venv`（make backend-venv 建的）
    ///   就是这条契约。
    #[test]
    fn the_project_venv_wins_over_the_system_python() {
        let dir = std::env::temp_dir().join(format!("sp-venv-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).expect("create the venv bin dir");
        // No interpreter yet ⇒ no venv python.
        assert!(AppConfig::python_in_venv(&bin).is_none());
        // The interpreter shows up ⇒ it is the one to use.
        let python = bin.join("python3");
        std::fs::write(&python, "#!/bin/sh\n").expect("write the fake interpreter");
        let found = AppConfig::python_in_venv(&bin).expect("the venv interpreter");
        assert_eq!(found, python.display().to_string());
        std::fs::remove_dir_all(&dir).ok();
    }
}
