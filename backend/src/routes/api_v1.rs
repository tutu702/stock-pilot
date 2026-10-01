//! `/api/v1/*` mount point.
//!
//! Routing map:
//! - `/api/v1/auth/{register,login,refresh,logout,verify-code,forgot-password}` — public (Issues #3 + #4)
//! - `/api/v1/health`                                                         — public
//! - `/api/v1/me`                                                             — protected (Issue #2 demo)
//! - `/api/v1/settings*`                                                      — protected (Issue #5)
//! - `/api/v1/*` future                                                       — Issue #6+

use axum::{extract::State, middleware::from_fn_with_state, routing::get, Json, Router};
use serde_json::{json, Value};

use super::ai as ai_routes;
use super::auth as auth_routes;
use super::backtest as backtest_routes;
use super::market as market_routes;
use super::messages as messages_routes;
use super::news as news_routes;
use super::settings as settings_routes;
use super::stocks as stock_routes;
use super::strategy as strategy_routes;
use super::watchlist as watchlist_routes;
use super::ws as ws_routes;
use crate::middleware;
use crate::middleware::auth::UserContext;
use crate::state::AppState;

/// Build the versioned API router. Sub-routers are kept `Router<AppState>`
/// so handlers/middleware can both pull `State<AppState>`.
///
/// Scope split (Issue #3):
///   * `public`     — /health + /auth/* — no JWT, no per-user rate-limit
///   * `protected`  — /me + /settings* — JWT required, 60/min/user
///
/// Rate-limit is intentionally NOT applied at api_v1 scope because
/// auth/register and /health must stay cheap and unauthenticated.
/// Tighter per-route limits are layered by individual routes (Issue #3
/// login applies its own 5/5min/email limit).
pub fn router(state: AppState) -> Router<AppState> {
    let auth_router: Router<AppState> = auth_routes::router(state.clone());
    let settings_router: Router<AppState> = settings_routes::router(state.clone());
    let stock_router: Router<AppState> = stock_routes::router(state.clone());
    let market_router: Router<AppState> = market_routes::router(state.clone());
    let watchlist_router: Router<AppState> = watchlist_routes::router(state.clone());
    let strategy_router: Router<AppState> = strategy_routes::router(state.clone());
    let backtest_router: Router<AppState> = backtest_routes::router(state.clone());
    let ai_router: Router<AppState> = ai_routes::router(state.clone());
    let news_router: Router<AppState> = news_routes::router(state.clone());
    let messages_router: Router<AppState> = messages_routes::router(state.clone());
    let ws_router: Router<AppState> = ws_routes::router(state.clone());

    let public = Router::new()
        .route("/health", get(health))
        .nest("/auth", auth_router)
        .merge(ws_router);

    let protected = Router::new()
        .route("/me", get(me))
        .nest("/settings", settings_router)
        .nest("/stocks", stock_router)
        .nest("/market", market_router)
        .nest("/watchlist", watchlist_router)
        .nest("/strategies", strategy_router)
        .nest("/backtest", backtest_router)
        .nest("/news", news_router)
        .nest("/messages", messages_router)
        .nest("/ai", ai_router)
        .route_layer(from_fn_with_state(
            state.clone(),
            middleware::rate_limit::middleware,
        ))
        .route_layer(from_fn_with_state(
            state.clone(),
            middleware::auth::middleware,
        ));

    Router::new()
        .merge(public)
        .merge(protected)
        .with_state(state)
}

/// Health check — public, no DB call.
pub async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "stock-pilot-backend",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// `GET /api/v1/me` — returns the user_id parsed from the bearer token.
pub async fn me(
    State(_state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> Json<Value> {
    Json(json!({
        "user_id": ctx.user_id,
        "token_type": ctx.token_type,
    }))
}
