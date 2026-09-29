//! External-dependency adapters.
//!
//! - `tickflow` — market data (Issue #6)
//! - `llm`      — OpenAI-compatible chat streaming (Issue #11)
//! - `akquant`  — backtest engine (Issue #15)

pub mod tickflow;

pub use tickflow::{
    current_cst, shared as shared_market_source, MarketSource, TickflowClient,
};