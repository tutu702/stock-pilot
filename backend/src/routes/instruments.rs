//! `GET /api/v1/instruments/search` three-layer matching search route.
//!
//! Three-layer matching: prefix / pinyin / contains. The `InstrumentsService`
//! loads its in-memory index at startup (~7000 rows) and serves each search
//! in < 5ms.

use axum::{
    extract::{Query, State},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;
use crate::services::instruments::{parse_asset_types, search_in, AssetTypeFilter, InstrumentHit};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/search", get(search))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub asset_types: Option<String>,
}

fn default_limit() -> usize {
    20
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub results: Vec<InstrumentHit>,
}

/// `GET /api/v1/instruments/search?q=&limit=&asset_types=stock,etf,index`
async fn search(
    State(state): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<SearchResponse>> {
    let query = q.q.unwrap_or_default();
    if query.is_empty() {
        return Ok(Json(SearchResponse { results: vec![] }));
    }
    let limit = q.limit.clamp(1, 50);
    let asset_types = parse_asset_types(q.asset_types.as_deref());
    let asset_filter: Vec<AssetTypeFilter> = asset_types;

    let results = search_in(&state.instruments, &query, limit, &asset_filter);
    Ok(Json(SearchResponse { results }))
}
