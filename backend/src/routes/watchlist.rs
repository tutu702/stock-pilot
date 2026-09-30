//! Watchlist HTTP routes — Issue #10 (SPEC §4.6).
//!
//! Endpoints (relative to the `/api/v1/watchlist` mount):
//!   GET    /                        → WatchlistListResponse (cached 5s)
//!   POST   /                        → WatchlistItem (201)
//!   PATCH  /:id                     → WatchlistItem
//!   DELETE /:id                     → 204
//!   POST   /batch-delete            → BatchDeleteResponse
//!   GET    /groups                  → Vec<WatchlistGroupRow>
//!   POST   /groups                  → WatchlistGroupRow (201)
//!   GET    /export.csv              → text/csv (UTF-8 BOM)
//!
//! All endpoints sit behind the JWT middleware (the route layer is
//! mounted under `/watchlist` inside `routes::api_v1::protected`).

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::watchlist::{
    BatchDeleteInput, BatchDeleteResponse, CreateGroupInput, CreateWatchlistInput,
    PatchWatchlistInput, WatchlistGroupRow, WatchlistItem, WatchlistListResponse,
};
use crate::services::watchlist::WatchlistService;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_watchlist).post(add_watchlist))
        .route("/:id", patch(patch_watchlist).delete(remove_watchlist))
        .route("/batch-delete", post(batch_delete))
        .route("/groups", get(list_groups).post(add_group))
        .route("/export.csv", get(export_csv))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

/// Construct a per-request service. The Redis `ConnectionManager` is
/// `Clone`, so we just clone — no shared borrows.
fn make_service(state: &AppState) -> WatchlistService<'_> {
    WatchlistService {
        db: &state.db,
        quotes: &state.quotes,
        redis: state.redis.clone(),
    }
}

// ---------------------------------------------------------------------------
// GET /api/v1/watchlist
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ListQuery {
    group: Option<String>,
    page: Option<u32>,
    page_size: Option<u32>,
}

async fn list_watchlist(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let mut svc = make_service(&state);
    let resp = svc
        .list(user_id, q.group.as_deref(), q.page, q.page_size)
        .await?;
    Ok(Json(resp))
}

// ---------------------------------------------------------------------------
// POST /api/v1/watchlist
// ---------------------------------------------------------------------------

async fn add_watchlist(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateWatchlistInput>,
) -> AppResult<(StatusCode, Json<WatchlistItem>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let mut svc = make_service(&state);
    let item = svc.add(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(item)))
}

// ---------------------------------------------------------------------------
// PATCH /api/v1/watchlist/:id
// ---------------------------------------------------------------------------

async fn patch_watchlist(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchWatchlistInput>,
) -> AppResult<Json<WatchlistItem>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service(&state);
    let item = svc.patch(user_id, id, input).await?;
    Ok(Json(item))
}

// ---------------------------------------------------------------------------
// DELETE /api/v1/watchlist/:id
// ---------------------------------------------------------------------------

async fn remove_watchlist(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service(&state);
    svc.remove(user_id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// POST /api/v1/watchlist/batch-delete
// ---------------------------------------------------------------------------

async fn batch_delete(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<BatchDeleteInput>,
) -> AppResult<Json<BatchDeleteResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let mut svc = make_service(&state);
    let resp = svc.batch_delete(user_id, input).await?;
    Ok(Json(resp))
}

// ---------------------------------------------------------------------------
// GET /api/v1/watchlist/groups
// ---------------------------------------------------------------------------

async fn list_groups(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<Vec<WatchlistGroupRow>>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let svc = make_service(&state);
    let rows = svc.list_groups(user_id).await?;
    Ok(Json(rows))
}

// ---------------------------------------------------------------------------
// POST /api/v1/watchlist/groups
// ---------------------------------------------------------------------------

async fn add_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateGroupInput>,
) -> AppResult<(StatusCode, Json<WatchlistGroupRow>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let mut svc = make_service(&state);
    let row = svc.add_group(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(row)))
}

// ---------------------------------------------------------------------------
// GET /api/v1/watchlist/export.csv
// ---------------------------------------------------------------------------

async fn export_csv(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<impl IntoResponse> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let svc = make_service(&state);
    let body = svc.export_csv(user_id).await?;

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=watchlist.csv"),
    );
    Ok((StatusCode::OK, headers, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper used by handlers — sanity-check the UUID parse failure
    /// path surfaces `AuthTokenExpired` (matches the convention used
    /// by `routes::stocks` and `routes::settings`).
    #[test]
    fn parse_uuid_rejects_garbage_with_auth_expired() {
        assert_eq!(parse_uuid("not-a-uuid"), Err(AppError::AuthTokenExpired));
    }

    #[test]
    fn parse_uuid_accepts_well_formed() {
        let u = Uuid::new_v4();
        assert_eq!(parse_uuid(&u.to_string()).unwrap(), u);
    }
}
