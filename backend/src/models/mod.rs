//! Shared DTOs and domain types.
//!
//! Concrete types (`User`, `Stock`, `WatchlistItem`, ...) are added in
//! subsequent issues alongside the corresponding repositories.

pub mod backtest;
pub mod codes;
pub mod factor;
pub mod levels;
pub mod market;
pub mod messages;
pub mod news;
pub mod recap;
pub mod signal;
pub mod strategy;
pub mod watchlist;

pub use backtest::*;
pub use factor::*;
pub use market::*;
pub use messages::*;
pub use news::*;
pub use signal::*;
pub use strategy::*;
pub use watchlist::*;
