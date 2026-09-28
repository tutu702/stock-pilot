//! Middleware module — sub-module-by-concern.
//!
//! - [`trace_id`]      — `x-request-id` propagation (Issue #2)
//! - [`cors`]          — CORS layer with the allow-list from `AppConfig`
//! - [`auth`]          — JWT bearer extraction + `UserContext` (Issue #2)
//! - [`rate_limit`]    — Redis sliding-window per SPEC §7.4 (Issue #2)
//! - [`scrub`]         — log masking helper used by the subscriber layer
//!
//! Everything lives behind the same `pub use` re-exports so the top-level
//! router only deals with named middleware functions.

pub mod auth;
pub mod cors;
pub mod rate_limit;
pub mod scrub;
pub mod trace_id;
