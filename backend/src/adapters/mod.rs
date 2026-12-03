//! External-dependency adapters.
//!
//! - `tickflow` — market data (Issue #6)
//! - `llm`      — OpenAI-compatible chat streaming (Issue #11)
//! - `akquant`  — backtest engine (Issue #15)
//! - `fuyao`    — 同花顺官方金融数据 API(数据源插件化)
//!
//! 数据源插件机制的底座在 `provider`(契约) 与 `registry`(注册表)。

pub mod akquant;
pub mod fuyao;
pub mod llm;
pub mod provider;
pub mod registry;
pub mod tickflow;

pub use akquant::{
    metric_4dp, AkquantAdapter, BacktestConfig, BacktestEngine, BacktestMetrics, BacktestReport,
    Bar, BarSeries, CostModel, EquityPoint, HoldingsSummary, InProcessEngine, RebalanceFrequency,
    StrategySpec, TradeRow, TradeSide, WeightMethod, ALLOWED_PERIODS,
};
pub use llm::{
    provider_from_env, ChatMessage, ChatOptions, ChatRole, LlmProvider, OpenAiCompatProvider,
    StreamEvent, ToolCallRef, Usage,
};
pub use provider::{Dataset, KeyProbe, MarketSource, ProviderManifest};
pub use registry::ProviderRegistry;
pub use tickflow::{
    current_cst, shared as shared_market_source, MarketSource as TickflowMarketSource,
    TickflowClient,
};
