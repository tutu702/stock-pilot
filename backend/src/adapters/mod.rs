//! External-dependency adapters.
//!
//! - `tickflow` — market data (Issue #6)
//! - `llm`      — OpenAI-compatible chat streaming (Issue #11)
//! - `akquant`  — backtest engine (Issue #15)
//! - `fuyao`    — 同花顺官方金融数据 API(数据源插件化)
//! - `strategy_runtime` — 策略 Python 运行时（方案 §7.9）
//!
//! 数据源插件机制的底座在 `provider`(契约) 与 `registry`(注册表)。

pub mod akquant;
pub mod fuyao;
pub mod llm;
pub mod provider;
pub mod registry;
pub mod strategy_runtime;
pub mod tickflow;

// ★ 引擎契约 `BacktestEngine` **不在这里** —— 它的所有者是业务层
//   （`services/backtest/engine.rs`，方案 §8.1）。`adapters/` 只放外部
//   依赖的实现。
pub use akquant::{AkquantEngine, DEFAULT_ENGINE_TIMEOUT};
pub use llm::{
    provider_from_env, ChatMessage, ChatOptions, ChatRole, LlmProvider, OpenAiCompatProvider,
    StreamEvent, ToolCallRef, Usage,
};
pub use provider::{Dataset, KeyProbe, MarketSource, ProviderManifest};
pub use registry::ProviderRegistry;
pub use strategy_runtime::{
    MaskOutcome, MaskRequest, RuntimeError, StrategyRuntime, SubprocessRuntime,
};
pub use tickflow::{
    current_cst, shared as shared_market_source, MarketSource as TickflowMarketSource,
    TickflowClient,
};
