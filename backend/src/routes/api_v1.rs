//! `/api/v1/*` mount point.
//!
//! Today: just `/api/v1/health`. Subsequent issues add `/auth`, `/market`,
//! `/stocks`, `/watchlist`, `/strategies`, `/backtest`, `/ai`, `/news`,
//! `/messages`, `/settings`.

use axum::{routing::get, Json, Router};
use serde_json::json;

pub fn router() -> Router {
    Router::new().route(
        "/health",
        get(|| async {
            Json(json!({
                "status": "ok",
                "service": "stock-pilot",
                "version": env!("CARGO_PKG_VERSION"),
            }))
        }),
    )
}
