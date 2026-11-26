//! Market routes — Issue #7 (SPEC §4.4).
//!
//! Five public GET handlers that back the dashboard / P05 page:
//!   `GET /market/status`
//!   `GET /market/indices`
//!   `GET /market/stats`
//!   `GET /market/rank/:type`
//!   `GET /market/sectors?kind=&limit=`
//!
//! All four are JWT-protected (logged-in users only, per SPEC §7.1) and
//! tolerate upstream degradation: when the sampler has flipped the shared
//! [`MarketHealth`] to `Degraded`, the responses surface the cached last
//! value with `data_source: "degraded"` so the frontend can show the
//! "数据滞后" badge without going dark.
//!
//! The `rank/:type` handler validates `type ∈ {gainers, losers, volume}`
//! at the route boundary — bad types return `400 validation.required`
//! before we hit the upstream (AC §2).

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::models::market::{MarketStats, MarketStatus, RankResponse, SectorResponse};
use crate::services::market::{SectorKind, SectorService};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    // Routes are mounted under `/market` by `routes::api_v1::router`, so
    // we register the leaf paths only (matching the `auth` / `settings` /
    // `stocks` pattern). Adding a `/market` prefix here would produce
    // `/market/market/status` after the `.nest()` call.
    Router::new()
        .route("/status", get(status))
        .route("/indices", get(indices))
        .route("/stats", get(stats))
        .route("/rank/:type", get(rank))
        .route("/sectors", get(sectors))
        .with_state(state)
}

#[derive(Deserialize)]
struct RankQuery {
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
struct SectorsQuery {
    /// `all` | `industry` | `concept`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn status(State(state): State<AppState>) -> AppResult<Json<MarketStatus>> {
    match state.market.status().await {
        Ok(mut s) => {
            // Tag the response with our degraded flag so the dashboard
            // renders "数据滞后" without needing a separate /health probe.
            if state.market_health.current() == crate::adapters::tickflow::MarketHealth::Degraded {
                s.data_source = "degraded".into();
            }
            Ok(Json(s))
        }
        Err(e) => Err(e),
    }
}

async fn indices(State(state): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    match state.market.indices().await {
        Ok(items) => Ok(Json(serde_json::json!({ "items": items }))),
        Err(e) => Err(e),
    }
}

async fn stats(State(state): State<AppState>) -> AppResult<Json<MarketStats>> {
    state.market.stats().await.map(Json)
}

async fn rank(
    State(state): State<AppState>,
    Path(rank_type): Path<String>,
    Query(q): Query<RankQuery>,
) -> AppResult<Json<RankResponse>> {
    // Validate the rank type at the route boundary. Unknown values return
    // 400 (SPEC §4.4 / Issue #7 AC §2) — no upstream round-trip wasted.
    match rank_type.as_str() {
        "gainers" | "losers" | "volume" | "turnover" => {}
        _ => return Err(AppError::ValidationRequired),
    }
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    state.market.rank(&rank_type, limit).await.map(Json)
}

/// `GET /api/v1/market/sectors?kind=industry&limit=10`
///
/// The board (板块) ranking — the equal-weighted average change of every
/// board plus its strongest stock.
async fn sectors(
    State(state): State<AppState>,
    Query(q): Query<SectorsQuery>,
) -> AppResult<Json<SectorResponse>> {
    let kind = match q.kind.as_deref() {
        Some(raw) => SectorKind::parse(raw).ok_or(AppError::ValidationRequired)?,
        None => SectorKind::All,
    };
    let limit = q.limit.unwrap_or(10).clamp(1, 50);
    let mut redis = state.redis.clone();
    let svc = SectorService {
        market: &state.market,
    };
    svc.ranking(kind, limit, redis.as_mut()).await.map(Json)
}
