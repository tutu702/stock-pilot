//! Service layer.
//!
//! Business-logic orchestration. Concrete services live in submodules:
//! `auth` handles register/login/refresh/logout; `market` exposes snapshot
//! reads; plus `watchlist`, `strategy`, `backtest`, `news`, `ai`, `settings`.

pub mod ai;
pub mod ai_stream;
pub mod auth;
pub mod backtest;
pub mod daily_metrics;
pub mod data_source;
pub mod emotion;
pub mod expr;
pub mod factor;
pub mod indicators;
pub mod instruments;
pub mod kline;
pub mod levels;
pub mod market;
pub mod market_backfill;
pub mod market_history;
pub mod market_overview;
pub mod messages;
pub mod news;
pub mod prompt_focus;
pub mod recap;
pub mod report_store;
pub mod sandbox;
pub mod settings;
pub mod stock_analysis;
pub mod stocks;
pub mod strategy;
pub mod user_preference;
pub mod verify_code;
pub mod watchlist;
pub mod watchlist_import;
