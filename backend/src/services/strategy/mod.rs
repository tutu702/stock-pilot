//! Strategy engine.
//!
//! Strategies are declarative JSON documents on disk. The engine loads
//! them into a registry, resolves the user's overrides, evaluates the
//! entry conditions against the whole market and scores the survivors.
//!
//! * [`types`] — the document format and its value types
//! * [`factors`] — the registry of derived values a strategy may use
//! * [`eval`] — condition tree evaluation
//! * [`filters`] — the baseline every strategy inherits
//! * [`scoring`] — factor normalization and weighted scoring
//! * [`registry`] — loading strategies from disk
//! * [`overrides`] — per-user adjustments
//! * [`pool`] — the user-owned strategies stored in Postgres
//! * [`cache`] — cached run results
//! * [`data`] — daily bars and instrument profiles
//! * [`engine`] — the run flow

pub mod cache;
pub mod data;
pub mod engine;
pub mod eval;
pub mod factors;
pub mod filters;
pub mod overrides;
pub mod pool;
pub mod registry;
pub mod scoring;
pub mod types;

pub use types::{
    BasicFilter, Comparator, ParamSpec, Params, ScoreDirection, StrategyCondition,
    StrategyDefinition, StrategySource,
};
