//! HTTP route modules.
//!
//! - `root`        — build/version banner on `/`
//! - `api_v1`      — `/api/v1/*` mount point
//! - `health`      — `/api/v1/health` liveness probe
//! - `market`      — `/api/v1/market/*` (Issue #7)
//! - `ws`          — `/api/v1/ws/market` WebSocket gateway (Issue #7)
//! - `watchlist`   — `/watchlist/*` (Issue #10)
//! - `ai`          — `/ai/*` (Issue #12)
//! - `backtest`    — `/backtest/*` (Issue #16)
//! - `news`        — `/news/*` (Issue #17)

pub mod ai;
pub mod api_v1;
pub mod auth;
pub mod backtest;
pub mod market;
pub mod messages;
pub mod news;
pub mod root;
pub mod settings;
pub mod stocks;
pub mod strategy;
pub mod watchlist;
pub mod ws;
