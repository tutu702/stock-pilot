//! Watchlist HTTP routes.
//!
//! Endpoints:
//!   - GET `/enriched` — row-level enriched data
//!   - POST `/`, POST `/batch`, DELETE `/{id}`, DELETE `/`
//!   - POST `/{code}/top` — move to top
//!   - GET/POST `/groups`, PUT/DELETE `/groups/{id}` — group CRUD
//!   - PUT `/groups/reorder` — group reorder
//!   - POST `/groups/{id}/clear` — clear group
//!   - POST/DELETE `/groups/{gid}/members/{sym}` — group member add/remove
//!   - POST `/import-image`, POST `/import-csv`, POST `/import-codes`
//!   - GET `/ocr-status`

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{any, delete, get, post, put},
    Json, Router,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::watchlist::{
    BatchCreateWatchlistInput, CreateGroupInput, CreateWatchlistInput,
    EnrichedResponse, ImportCodesInput, ImportResult, OcrStatus, PatchGroupInput,
    PatchWatchlistInput, ReorderGroupsInput, WatchlistGroup, WatchlistItem,
    WatchlistListResponse,
};
use crate::services::watchlist::WatchlistService;
use crate::state::AppState;

// ─── Query / Path DTOs ──────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct EnrichedQuery {
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub ext_columns: Option<String>,
}

// ─── helpers ────────────────────────────────────────────────────────

fn parse_user_id(ctx: &UserContext) -> AppResult<Uuid> {
    Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)
}

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::ValidationRequired)
}

fn make_service_mut(state: &AppState) -> WatchlistService<'_> {
    WatchlistService {
        db: &state.db,
        quotes: &state.quotes,
        redis: state.redis.clone(),
    }
}

// ─── handlers ───────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/enriched`
async fn enriched(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<EnrichedQuery>,
) -> AppResult<Json<EnrichedResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let ext: Vec<String> = q
        .ext_columns
        .as_deref()
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let resp = svc.enriched(user_id, q.group.as_deref(), &ext).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/watchlist` (simple list — without quotes)
async fn list(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let resp = svc.list_all(user_id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist`
async fn add(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateWatchlistInput>,
) -> AppResult<(StatusCode, Json<WatchlistItem>)> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let item = svc.add(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(item)))
}

/// `POST /api/v1/watchlist/batch`
async fn batch_add(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<BatchCreateWatchlistInput>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.add_batch(user_id, input).await?;
    Ok(Json(resp))
}

/// `PATCH /api/v1/watchlist/{id}`
async fn patch(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchWatchlistInput>,
) -> AppResult<Json<WatchlistItem>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let item = svc.patch(user_id, id, input).await?;
    Ok(Json(item))
}

/// `DELETE /api/v1/watchlist/{id}`
async fn remove(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.remove(user_id, id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist/{code}/top`
async fn move_to_top(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.move_to_top(user_id, &code).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/watchlist` (clear all)
async fn clear_all(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.clear_all(user_id).await?;
    Ok(Json(resp))
}

// ─── groups ─────────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/groups`
async fn list_groups(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<Vec<WatchlistGroup>>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let groups = svc.list_groups_with_counts(user_id).await?;
    Ok(Json(groups))
}

/// `POST /api/v1/watchlist/groups`
async fn create_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateGroupInput>,
) -> AppResult<(StatusCode, Json<WatchlistGroup>)> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let group = svc.create_group(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(group)))
}

/// `PUT /api/v1/watchlist/groups/{id}`
async fn patch_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchGroupInput>,
) -> AppResult<Json<WatchlistGroup>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let group = svc.patch_group(user_id, id, input).await?;
    Ok(Json(group))
}

/// `DELETE /api/v1/watchlist/groups/{id}`
async fn delete_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.delete_group(user_id, id).await?;
    Ok(Json(resp))
}

/// `PUT /api/v1/watchlist/groups/reorder`
async fn reorder_groups(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<ReorderGroupsInput>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    svc.reorder_groups(user_id, input).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// `POST /api/v1/watchlist/groups/{id}/clear`
async fn clear_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.clear_group(user_id, id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist/groups/{gid}/members/{sym}`
async fn add_member(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path((gid, sym)): Path<(String, String)>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let gid = parse_uuid(&gid)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.add_to_group(user_id, gid, &sym).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/watchlist/groups/{gid}/members/{sym}`
async fn remove_member(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path((gid, sym)): Path<(String, String)>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let gid = parse_uuid(&gid)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.remove_from_group(user_id, gid, &sym).await?;
    Ok(Json(resp))
}

// ─── imports ──────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/ocr-status`
async fn ocr_status(
    State(state): State<AppState>,
    _ctx: axum::extract::Extension<UserContext>,
) -> AppResult<Json<OcrStatus>> {
    let status = state.watchlist_import.ocr_status().await;
    Ok(Json(status))
}

/// `POST /api/v1/watchlist/import-codes` body
#[derive(Debug, Deserialize)]
struct ImportCodesBody {
    text: String,
}

/// `POST /api/v1/watchlist/import-codes`
async fn import_codes(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(body): Json<ImportCodesBody>,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let result = state.watchlist_import.import_codes(user_id, &body.text).await?;
    Ok(Json(result))
}

/// `POST /api/v1/watchlist/import-csv` multipart ≤5MB
async fn import_csv(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    mut multipart: Multipart,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let mut bytes = Bytes::new();
    while let Some(field) = multipart.next_field().await
        .map_err(|e| AppError::ValidationRequired)?
    {
        if field.name() == Some("file") {
            bytes = field.bytes().await
                .map_err(|e| AppError::Internal(format!("import-csv read field: {e}")))?;
            break;
        }
    }
    if bytes.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    let result = state.watchlist_import.import_csv(user_id, bytes).await?;
    Ok(Json(result))
}

/// `POST /api/v1/watchlist/import-image` multipart, up to 10 images
async fn import_image(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    mut multipart: Multipart,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let mut images = Vec::new();
    while let Some(field) = multipart.next_field().await
        .map_err(|e| AppError::ImportTooManyImages)?
    {
        if field.name() == Some("image") {
            let bytes = field.bytes().await
                .map_err(|e| AppError::Internal(format!("import-image read field: {e}")))?;
            images.push(bytes);
            if images.len() > 10 {
                return Err(AppError::ImportTooManyImages);
            }
        }
    }
    let result = state.watchlist_import.import_image(user_id, images).await?;
    Ok(Json(result))
}

// ─── router ─────────────────────────────────────────────────────────

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        // list / enriched
        .route("/", get(list))
        .route("/enriched", get(enriched))
        // single stock
        .route("/", post(add).delete(clear_all))
        .route("/batch", post(batch_add))
        .route("/{id}", axum::routing::patch(patch).delete(remove))
        .route("/{code:str}/top", post(move_to_top))
        // groups
        .route("/groups", get(list_groups).post(create_group))
        .route("/groups/reorder", put(reorder_groups))
        .route("/groups/{id}", axum::routing::patch(patch_group).delete(delete_group).put(patch_group))
        .route("/groups/{id}/clear", post(clear_group))
        .route("/groups/{gid}/members/{sym}", post(add_member).delete(remove_member))
        // imports — multipart caps: image 50MB / file 5MB
        .route("/import-image", post(import_image).layer(DefaultBodyLimit::max(50 * 1024 * 1024)))
        .route("/import-csv", post(import_csv).layer(DefaultBodyLimit::max(5 * 1024 * 1024)))
        .route("/import-codes", post(import_codes))
        .route("/ocr-status", get(ocr_status))
        .route("/*path", any(stub))
        .with_state(state)
}

async fn stub() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "code": "not_implemented",
            "message": "watchlist API endpoint not implemented",
        })),
    )
}
