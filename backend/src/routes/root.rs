//! Root router — banners and docs links for humans hitting the bare host.

use axum::{routing::get, Json, Router};
use serde_json::json;

use crate::state::AppState;

pub fn router(_state: AppState) -> Router<AppState> {
    Router::new().route(
        "/",
        get(|| async {
            Json(json!({
                "service": "stock-pilot",
                "version": env!("CARGO_PKG_VERSION"),
                "docs": "/api/v1/health",
            }))
        }),
    )
}
