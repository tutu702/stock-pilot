//! sqlx-backed repositories.
//!
//! One file per table, exposing typed query helpers. Every SQL string in
//! the codebase lives here — `routes/` and `services/` must not build
//! their own queries (see AGENTS.md, the layering contract).

pub mod adj_factor;
pub mod dataset_revision;
pub mod factor;
