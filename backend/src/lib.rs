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

use axum::{
    extract::State,
    middleware::{from_fn, from_fn_with_state},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::trace::TraceLayer;

pub use config::AppConfig;
pub use error::{AppError, AppResult};
pub use middleware::auth::{mint_token, UserContext};
pub use state::AppState;

/// Construct the top-level Axum router.
///
/// Layout:
/// - `/`                              — root (build info, public)
/// - `/api/v1/health`                 — liveness probe (no auth, no rate-limit)
/// - `/api/v1/me`                     — demo: returns the user_id from the bearer token
/// - `/api/v1/*`                      — versioned API (Issue #3+)
///
/// Middleware stack (applied outer → inner):
///   1. `TraceLayer`           — HTTP access logs (`tracing`)
///   2. CORS + security headers (X-Content-Type-Options: nosniff)
///   3. `trace_id`              — `x-request-id` propagation + log span
///   4. `auth`                  — JWT bearer verification (Issue #2)
///   5. `rate_limit`            — Redis sliding window per SPEC §7.4 (Issue #2)
///
/// State is applied at `/api/v1` scope so protected + health handlers can
/// both pull `AppState` via extractors.
pub fn build_router(state: AppState) -> Router {
    // Health is public — no auth, no rate-limit.
    let public = Router::new().route("/health", get(health));

    // Protected routes — auth required, generic 60/min/user rate-limited.
    let protected = Router::new()
        .route("/me", get(me))
        .route_layer(from_fn_with_state(
            state.clone(),
            middleware::rate_limit::middleware,
        ))
        .route_layer(from_fn_with_state(
            state.clone(),
            middleware::auth::middleware,
        ));

    let api_v1 = Router::new()
        .merge(public)
        .merge(protected)
        .with_state(state.clone());

    Router::new()
        .merge(routes::root::router(state.clone()))
        .nest("/api/v1", api_v1)
        .layer(middleware::cors::layer(&state.config))
        .layer(middleware::cors::security_headers())
        .layer(from_fn(middleware::trace_id::middleware))
        .layer(TraceLayer::new_for_http())
}

/// Health check — public, no auth, no DB call.
async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "stock-pilot-backend",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// `GET /api/v1/me` — returns the user_id parsed from the bearer token.
/// Issue #3 expands this into the user profile; Issue #2 uses it to prove
/// the auth middleware + `UserContext` plumbing works end-to-end.
async fn me(
    State(_state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> Json<Value> {
    Json(json!({
        "user_id": ctx.user_id,
        "token_type": ctx.token_type,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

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

    #[tokio::test]
    async fn root_endpoint_returns_build_info() {
        let app = build_router(AppState::dummy());
        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn me_endpoint_returns_user_id_for_valid_token() {
        let state = AppState::dummy();
        let user_id = "11111111-2222-3333-4444-555555555555";
        let token = mint_token(
            &state.config.jwt_secret,
            user_id,
            std::time::Duration::from_secs(60),
            "access",
        )
        .unwrap();

        let app = build_router(state);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/me")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn me_endpoint_rejects_missing_token() {
        let app = build_router(AppState::dummy());
        let response = app
            .oneshot(Request::builder().uri("/api/v1/me").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
