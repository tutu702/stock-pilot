//! Shared DTOs and domain types.
//!
//! Concrete types (`User`, `Stock`, `WatchlistItem`, ...) are added in
//! subsequent issues alongside the corresponding repositories.

pub mod market;
pub mod strategy;
pub mod watchlist;

pub use market::*;
pub use strategy::*;
pub use watchlist::*;
