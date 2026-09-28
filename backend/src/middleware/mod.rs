//! Middleware layers.
//!
//! Issue #2 adds: trace (correlation-id propagation), cors, JWT auth,
//! rate-limit (Redis sliding window).

// Placeholders for Issue #2. Empty sub-modules let `routes::api_v1` resolve
// the parent module without needing every concrete middleware on day one.
pub mod trace {
    pub fn layer<S>() -> tower::ServiceBuilder<tower::layer::util::Identity> {
        tower::ServiceBuilder::new()
    }
}

pub mod rate_limit {
    pub fn layer<S>() -> tower::ServiceBuilder<tower::layer::util::Identity> {
        tower::ServiceBuilder::new()
    }
}
