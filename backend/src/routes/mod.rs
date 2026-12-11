//! HTTP route modules.
//!
//! - `root` — build/version banner on `/`
//! - `api_v1` — `/api/v1/*` mount point
//! - `health` — `/api/v1/health` liveness probe
//! - `market` — `/api/v1/market/*`
//! - `ws` — `/api/v1/ws/market` WebSocket gateway
//! - `watchlist` — `/watchlist/*`
//! - `ai` — `/ai/*`
//! - `backtest` — `/backtest/*`
//! - `news` — `/news/*`

pub mod api_v1;
pub mod auth;
pub mod backtest;
pub mod data_sources;
pub mod factor;
pub mod instruments;
pub mod market;
pub mod messages;
pub mod news;
pub mod recap;
pub mod root;
pub mod settings;
pub mod signals;
pub mod stock_analysis;
pub mod stocks;
pub mod strategy;
pub mod watchlist;
pub mod ws;
