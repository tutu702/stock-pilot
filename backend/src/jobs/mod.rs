//! Background jobs (tokio::spawn at startup).
//!
//! - `market_sampler` — 15s snapshot refresh (Issue #6)
//! - `daily_sync`     — daily bars + instrument facts for the strategy engine
//! - `backtest_worker` — long-running task runner (Issue #16)
//! - `news_ingest`    — daily news scrape (Issue #17)
//! - `cleanup`        — expired task / message cleanup

pub mod daily_metrics;
pub mod daily_sync;
pub mod market_sampler;

pub use market_sampler::{
    new_hot_codes, new_quote_cache, run as run_market_sampler, track_hot, AtomicMarketHealth,
    HotCodes, QuoteCache,
};
