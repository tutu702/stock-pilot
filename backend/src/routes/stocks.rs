//! Stock routes — Issue #8 + #9 (SPEC §4.5).
//!
//! All endpoints validate `:code` first (returns 400
//! `validation.required` on a malformed ticker); `/api/v1/stocks/:code`
//! requires a valid JWT so the `is_watchlisted` flag can be scoped to the
//! caller.
//!
//! The other endpoints (kline, intraday, fundamentals, search) are also
//! protected — SPEC §7.1 lists stock data under "any logged-in user".
//! The router is mounted at `/stocks` inside `routes::api_v1::protected`,
//! so the routes below are relative to that mount.

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize as SerdeDeserialize;
use std::sync::Arc;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::market::{Fundamentals, IntradayPoint, KlineResponse, SearchHit};
use crate::services::kline::{self, CacheMetrics, KlineService};
use crate::services::stocks::{self, StockDetail};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/:code", get(detail))
        .route("/:code/kline", get(kline))
        .route("/:code/intraday", get(intraday))
        .route("/:code/fundamentals", get(fundamentals))
        .route("/search", get(search))
        .with_state(state)
}

// ---------------------------------------------------------------------------

#[derive(SerdeDeserialize)]
struct SearchQuery {
    q: Option<String>,
}

#[derive(SerdeDeserialize)]
struct KlineQuery {
    period: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

async fn detail(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<StockDetail>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let user_id = uuid::Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)?;
    let mut redis = state.redis.clone();
    let svc = stocks::make_service(&state);
    let detail = svc.detail(&code, user_id, redis.as_mut()).await?;
    Ok(Json(detail))
}

/// `GET /stocks/:code/kline?period=&from=&to=` — Issue #9.
async fn kline(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(q): Query<KlineQuery>,
) -> AppResult<Json<KlineResponse>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let period = q.period.as_deref().unwrap_or("day");
    let mut redis = state.redis.clone();
    let metrics = state.kline_metrics.clone();
    let svc = KlineService {
        market: &state.market,
        metrics,
    };
    let resp = svc
        .compute(
            &code,
            period,
            q.from.as_deref(),
            q.to.as_deref(),
            redis.as_mut(),
        )
        .await?;
    Ok(Json(resp))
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
