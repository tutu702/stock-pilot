//! Stock Pilot backend library.
//!
//! Exposes [`build_router`] for the binary and integration tests. Subsequent
//! issues (auth, market, AI, ...) hang new routes off [`routes::api_v1`].

pub mod adapters;
pub mod config;
pub mod error;
pub mod jobs;
pub mod middleware;
pub mod models;
pub mod repositories;
pub mod routes;
pub mod services;
pub mod state;

use axum::Router;
use tower_http::trace::TraceLayer;

pub use config::AppConfig;
pub use error::{AppError, AppResult};
pub use state::AppState;

/// Construct the top-level Axum router.
///
/// Layout:
/// - `/`               — root (build info)
/// - `/api/v1/health`  — liveness probe (no auth)
/// - `/api/v1/*`       — versioned API (mounted in `routes::api_v1`)
///
/// Issue #2 will add proper tracing (correlation-id), cors, JWT auth, and
/// rate-limit middleware layers; this initial scaffold only wires TraceLayer.
///
/// State threading note: the scaffold has no `State<AppState>` extractors yet,
/// so the tree is `Router<()>`. When Issue #3 introduces stateful auth
/// handlers, sub-routers will switch to `Router::new().route(..., get(handler)).with_state(state.clone())`
/// and the top-level build_router will likewise apply state before returning.
pub fn build_router(state: AppState) -> Router {
    tracing::debug!(?state.config.feature_ai, "build_router");
    Router::new()
        .merge(routes::root::router())
        .nest("/api/v1", routes::api_v1::router())
        .layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    /// Smoke test: `/api/v1/health` answers 200 without a live DB.
    #[tokio::test]
    async fn health_endpoint_responds_200() {
        let app = build_router(AppState::dummy());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Smoke test: `GET /` returns build info.
    #[tokio::test]
    async fn root_endpoint_returns_build_info() {
        let app = build_router(AppState::dummy());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
