//! Stock routes — Issue #8 (SPEC §4.5).
//!
//! All four endpoints validate `:code` first (returns 400
//! `validation.required` on a malformed ticker); `/stocks/:code` requires a
//! valid JWT so the `is_watchlisted` flag can be scoped to the caller.
//!
//! The other three endpoints (intraday, fundamentals, search) are also
//! protected — SPEC §7.1 lists stock data under "any logged-in user".

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize as SerdeDeserialize;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::market::{Fundamentals, IntradayPoint, SearchHit};
use crate::services::stocks::{self, StockDetail};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/stocks/:code", get(detail))
        .route("/stocks/:code/intraday", get(intraday))
        .route("/stocks/:code/fundamentals", get(fundamentals))
        .route("/stocks/search", get(search))
        .with_state(state)
}

// ---------------------------------------------------------------------------

#[derive(SerdeDeserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn detail(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<StockDetail>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let user_id = uuid::Uuid::parse_str(&ctx.user_id)
        .map_err(|_| AppError::AuthTokenExpired)?;
    let mut redis = state.redis.clone();
    let svc = stocks::make_service(&state);
    let detail = svc.detail(&code, user_id, redis.as_mut()).await?;
    Ok(Json(detail))
}

async fn intraday(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> AppResult<Json<Vec<IntradayPoint>>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let svc = stocks::make_service(&state);
    let points = svc.intraday(&code).await?;
    Ok(Json(points))
}

async fn fundamentals(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> AppResult<Json<Fundamentals>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let svc = stocks::make_service(&state);
    let f = svc.fundamentals(&code).await?;
    Ok(Json(f))
}

async fn search(
    State(state): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Vec<SearchHit>>> {
    let query = q.q.unwrap_or_default();
    if query.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    let svc = stocks::make_service(&state);
    let hits = svc.search(&query)?;
    Ok(Json(hits))
}