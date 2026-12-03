//! Stock Pilot backend library.
//!
//! Exposes [`build_router`] for the binary and integration tests. Subsequent
//! issues (auth, market, AI, ...) hang new routes off [`routes::api_v1`].

pub mod adapters;
pub mod config;
pub mod crypto;
pub mod error;
pub mod jobs;
pub mod middleware;
pub mod models;
pub mod repositories;
pub mod routes;
pub mod services;
pub mod sql;
pub mod state;

use axum::response::IntoResponse;
use axum::{extract::State, middleware::from_fn, Json, Router};
use serde_json::{json, Value};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::trace::TraceLayer;

pub use config::AppConfig;
pub use error::{AppError, AppResult};
pub use middleware::auth::{parse_token, UserContext};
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
///   1. `CatchPanicLayer`      — handler panic → JSON 500 信封(不是断连接)
///   2. `TraceLayer`           — HTTP access logs (`tracing`)
///   3. CORS + security headers (X-Content-Type-Options: nosniff)
///   4. `trace_id`              — `x-request-id` propagation + log span
///   5. `auth`                  — JWT bearer verification (Issue #2)
///   6. `rate_limit`            — Redis sliding window per SPEC §7.4 (Issue #2)
///
/// State is applied at `/api/v1` scope so protected + health handlers can
/// both pull `AppState` via extractors.
pub fn build_router(state: AppState) -> Router {
    // All sub-routers are Router<AppState> so they compose via merge/nest
    // without type unification friction. `.with_state(state)` on the outer
    // converts the whole tree into `Router<()>` for `axum::serve`.
    Router::new()
        .merge(routes::root::router(state.clone()))
        .nest("/api/v1", routes::api_v1::router(state.clone()))
        // ★ handler panic → 一条**可读**的 JSON 500, 而不是把连接掐断。
        //   断连接时浏览器/Vite 代理只会看到「500 Internal Server Error
        //   (text/plain)」—— 用户和开发者都看不出是哪儿炸了。
        .layer(CatchPanicLayer::custom(handle_panic))
        .layer(middleware::cors::layer(&state.config))
        .layer(middleware::cors::security_headers())
        .layer(from_fn(middleware::trace_id::middleware))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// panic → JSON 500 信封。
///
/// 正文里带上 panic 的原因(位置 + 消息) —— 只在服务端日志里留痕的话,
/// 前端只能看到一句没头没尾的「加载失败」。
fn handle_panic(panic: Box<dyn std::any::Any + Send + 'static>) -> axum::response::Response {
    let detail = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown panic".to_string());
    tracing::error!(panic = %detail, "handler panicked — returning a JSON error envelope");
    let body = serde_json::json!({
        "code": "internal.panic",
        "message": format!("服务端内部错误: {detail}"),
    });
    (
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(body),
    )
        .into_response()
}

/// Health check — public, no auth, no DB call. Kept for callers that hit
/// `/api/v1/health` via the older path; the canonical handler now lives in
/// `routes::api_v1`.
#[allow(dead_code)]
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
#[allow(dead_code)]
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
    use axum::routing::any;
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

    /// 行情推送端点必须真的存在。
    ///
    /// 前端 `hooks/useQuoteStream.ts` 的 `EventSource` 连的就是
    /// `/api/v1/intraday/stream` —— 端点不存在时它只会安静地 404 然后
    /// 无限重连, 页面看着正常, 实时推送却是死的。
    ///
    /// 用一个路由**不接受**的方法去探: 路径匹配上 → 405; 没匹配上 →
    /// 落到 fallback 的 501。
    #[tokio::test]
    async fn the_market_stream_endpoint_resolves_to_a_route() {
        let app = Router::new()
            .nest("/api/v1", routes::ws::router(AppState::dummy()))
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        let status = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/intraday/stream")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status();
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "/api/v1/intraday/stream did not resolve to a route (got {status})"
        );
    }

    #[tokio::test]
    async fn me_endpoint_returns_user_id_for_valid_token() {
        let state = AppState::dummy();
        let user_id = "11111111-2222-3333-4444-555555555555";
        let token = parse_token(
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
            .oneshot(
                Request::builder()
                    .uri("/api/v1/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// Path-parameter routes must actually match.
    ///
    /// axum 0.7 uses matchit 0.7, whose parameter syntax is `:name`.
    /// The axum-0.8 `{name}` syntax is silently treated as a literal
    /// segment there, so such a route never matches and the request
    /// falls through to the catch-all stub (501). These tests probe the
    /// routers directly to catch that class of regression.
    ///
    /// The probes use `GET` on `POST`-only routes: a matched path with
    /// the wrong method answers 405, an unmatched path falls through to
    /// the fallback (501). Neither reaches a handler, so no DB is needed.
    async fn watchlist_route_status(uri: &str) -> StatusCode {
        let app = routes::watchlist::router(AppState::dummy()).with_state(AppState::dummy());
        app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    /// Same probe, but with an explicit method.
    async fn watchlist_route_status_with(method: &str, uri: &str) -> StatusCode {
        let app = routes::watchlist::router(AppState::dummy()).with_state(AppState::dummy());
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn watchlist_path_parameter_routes_match() {
        // `/:code/top` — the route the frontend calls to move a stock
        // to the top of the watchlist.
        assert_eq!(
            watchlist_route_status("/SZ000636/top").await,
            StatusCode::METHOD_NOT_ALLOWED,
        );
        // `/groups/:gid/members/:sym`
        assert_eq!(
            watchlist_route_status("/groups/11111111-2222-3333-4444-555555555555/members/SZ000636")
                .await,
            StatusCode::METHOD_NOT_ALLOWED,
        );
        // `/groups/:id/clear`
        assert_eq!(
            watchlist_route_status("/groups/11111111-2222-3333-4444-555555555555/clear").await,
            StatusCode::METHOD_NOT_ALLOWED,
        );
    }

    /// Every documented watchlist endpoint must resolve to a route.
    ///
    /// Each path is probed with a method the route does *not* accept: a
    /// matched path answers 405, an unmatched one falls through to the
    /// fallback stub (501 `not_implemented`). This is the regression that
    /// made `POST /watchlist/{code}/top` answer 501 — the axum-0.8 `{id}`
    /// syntax on axum 0.7 is a literal segment, so the route never
    /// matched.
    #[tokio::test]
    async fn every_watchlist_endpoint_resolves_to_a_route() {
        let gid = "11111111-2222-3333-4444-555555555555";
        // (uri, probe method) — the probe method is one the route does
        // *not* accept, so a matched path answers 405 instead of running
        // a handler.
        let cases: &[(&str, &str)] = &[
            ("/", "PUT"),
            ("/enriched", "POST"),
            ("/metrics", "POST"),
            ("/batch", "GET"),
            ("/11111111-2222-3333-4444-555555555555", "GET"),
            ("/SZ000636/top", "GET"),
            ("/groups", "PUT"),
            ("/groups/reorder", "GET"),
            (&format!("/groups/{gid}"), "GET"),
            (&format!("/groups/{gid}/clear"), "GET"),
            (&format!("/groups/{gid}/members/SZ000636"), "GET"),
            ("/ocr-status", "POST"),
            ("/import-image", "GET"),
            ("/import-csv", "GET"),
            ("/import-codes", "GET"),
        ];

        for (uri, probe_method) in cases {
            let status = watchlist_route_status_with(probe_method, uri).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{probe_method} {uri} did not resolve to a route (got {status})"
            );
        }
    }

    #[tokio::test]
    async fn unmatched_watchlist_path_falls_back_to_the_stub() {
        // A path that matches no route at all falls through to the
        // fallback, which answers 501 `not_implemented` for endpoints
        // the API has not implemented yet.
        assert_eq!(
            watchlist_route_status("/not/an/endpoint").await,
            StatusCode::NOT_IMPLEMENTED,
        );
    }

    #[tokio::test]
    async fn settings_preference_route_matches() {
        let app = routes::settings::router(AppState::dummy()).with_state(AppState::dummy());
        let response = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/preferences/some.key")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // `PUT`-only route probed with GET → the path matched (405),
        // rather than falling through to a 404.
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    /// Every AI-research endpoint must resolve to a route.
    ///
    /// Each path is probed with a method the route does *not* accept: a
    /// matched path answers 405, an unmatched one falls through to the
    /// fallback stub (501). The axum-0.8 `{id}` syntax on axum 0.7 is a
    /// literal segment, so a wrong parameter syntax silently never
    /// matches — this probe is the regression guard for that.
    async fn research_route_status(method: &str, uri: &str) -> StatusCode {
        // The sub-routers are probed directly — the api_v1 mount carries the
        // JWT middleware, which would answer 401 before the router ever
        // decides whether the path matched.
        let app = Router::new()
            .nest("/recap", routes::recap::router(AppState::dummy()))
            .nest(
                "/analysis/stock",
                routes::stock_analysis::router(AppState::dummy()),
            )
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn every_research_endpoint_resolves_to_a_route() {
        let id = "11111111-2222-3333-4444-555555555555";
        let cases: &[(&str, &str)] = &[
            // market recap
            ("/recap/overview", "POST"),
            ("/recap/stream", "GET"),
            ("/recap/prompt", "POST"),
            ("/recap/reports", "PUT"),
            (&format!("/recap/reports/{id}"), "GET"),
            // stock analysis
            ("/analysis/stock/stream", "GET"),
            ("/analysis/stock/reports", "PUT"),
            (&format!("/analysis/stock/reports/{id}"), "GET"),
        ];

        for (uri, probe_method) in cases {
            let status = research_route_status(probe_method, uri).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{probe_method} {uri} did not resolve to a route (got {status})"
            );
        }
    }
}
