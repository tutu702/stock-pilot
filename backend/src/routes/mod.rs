//! HTTP route modules.
//!
//! - `root`        — build/version banner on `/`
//! - `api_v1`      — `/api/v1/*` mount point
//! - `health`      — `/api/v1/health` liveness probe

pub mod api_v1;
pub mod auth;
pub mod root;
pub mod settings;
