//! HTTP routes for messages — Issue #18 (SPEC §4.10).
//!
//! Mounted at `/messages` inside `routes::api_v1::protected`. The
//! badge poller hits `/messages/unread-count` on the same surface.

use axum::{
    extract::{Path, Query, State},
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::messages::{
    MessageCategory, MessageDto, MessageListResponse, PatchMessageRequest, ReadAllRequest,
    ReadAllResponse, UnreadCountResponse,
};
use crate::services::messages as msgs;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    // ★ 路径是**相对**的 —— 这个路由在 `api_v1` 里被 `nest("/messages")`
    //   挂载。写绝对路径(`/messages/...`)会变成 `/api/v1/messages/messages/...`,
    //   前端按 `/api/v1/messages/unread-count` 调 → 404。
    Router::new()
        .route("/", get(list_handler))
        .route("/unread-count", get(unread_count_handler))
        .route("/:id", get(get_handler).patch(patch_handler))
        .route("/read-all", post(read_all_handler))
        .with_state(state)
}

// ── Handlers ──────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    page_size: Option<u32>,
}

async fn list_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<MessageListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let category = match q.category.as_deref() {
        Some(c) => Some(MessageCategory::from_str(c)?),
        None => None,
    };
    let resp = msgs::list_messages(
        &state.db,
        user_id,
        category,
        q.page.unwrap_or(1),
        q.page_size.unwrap_or(30),
    )
    .await?;
    Ok(Json(resp))
}

async fn unread_count_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
) -> AppResult<Json<UnreadCountResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let resp = msgs::unread_count(&state.db, user_id).await?;
    Ok(Json(resp))
}

async fn get_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<MessageDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::ValidationRequired)?;
    let resp = msgs::mark_read(&state.db, user_id, id, true).await?;
    Ok(Json(resp))
}

async fn patch_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
    Json(req): Json<PatchMessageRequest>,
) -> AppResult<Json<MessageDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::ValidationRequired)?;
    let resp = msgs::mark_read(&state.db, user_id, id, req.is_read).await?;
    Ok(Json(resp))
}

async fn read_all_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<ReadAllRequest>,
) -> AppResult<Json<ReadAllResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let resp = msgs::read_all(&state.db, user_id, req.category).await?;
    Ok(Json(resp))
}

// ── Helpers ───────────────────────────────────────────────────────────

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}
