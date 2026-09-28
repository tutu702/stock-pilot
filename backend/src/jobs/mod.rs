//! Background jobs (tokio::spawn at startup).
//!
//! - `market_sampler` — 3s snapshot refresh (Issue #6)
//! - `backtest_worker` — long-running task runner (Issue #16)
//! - `news_ingest`    — daily news scrape (Issue #17)
//! - `cleanup`        — expired task / message cleanup
