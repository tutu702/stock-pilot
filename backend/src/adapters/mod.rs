//! External-dependency adapters.
//!
//! - `tickflow` — market data (Issue #6)
//! - `llm`      — OpenAI-compatible chat streaming (Issue #11)
//! - `akquant`  — backtest engine (Issue #15)

pub mod akquant;
pub mod llm;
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
pub use tickflow::{current_cst, shared as shared_market_source, MarketSource, TickflowClient};
