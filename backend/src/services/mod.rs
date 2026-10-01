//! Service layer.
//!
//! Business logic orchestration. Concrete services live in submodules:
//! [`auth`] for register/login/refresh/logout, [`market`] for snapshot
//! reading, [`watchlist`], [`strategy`], [`backtest`], [`news`], [`ai`], [`settings`].

pub mod ai;
pub mod auth;
pub mod backtest;
pub mod indicators;
pub mod kline;
pub mod messages;
pub mod news;
pub mod sandbox;
pub mod settings;
pub mod stocks;
pub mod strategy;
pub mod verify_code;
pub mod watchlist;
