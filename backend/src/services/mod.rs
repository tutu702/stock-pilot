//! Service layer.
//!
//! Business-logic orchestration. Concrete services live in submodules:
//! `auth` handles register/login/refresh/logout; `market` exposes snapshot
//! reads; plus `watchlist`, `strategy`, `backtest`, `news`, `ai`, `settings`.

pub mod ai;
pub mod auth;
pub mod backtest;
pub mod daily_metrics;
pub mod indicators;
pub mod instruments;
pub mod kline;
pub mod levels;
pub mod market;
pub mod messages;
pub mod news;
pub mod sandbox;
pub mod settings;
pub mod stocks;
pub mod strategy;
pub mod user_preference;
pub mod verify_code;
pub mod watchlist;
pub mod watchlist_import;
