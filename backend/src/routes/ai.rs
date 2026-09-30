//! AI HTTP routes — Issue #12 (SPEC §4.9).
//!
//! Endpoints (all JWT-protected, relative to the `/api/v1/ai` mount):
//!   POST   /conversations                       → Conversation (201)
//!   GET    /conversations?scene=&starred=       → { items: Conversation[] }
//!   GET    /conversations/:id                   → ConversationDetail
//!   PATCH  /conversations/:id                   → Conversation
//!   DELETE /conversations/:id                   → 204
//!   GET    /conversations/:id/messages?before_ts= → { items: Message[] }
//!   POST   /conversations/:id/stream            → text/event-stream
//!   POST   /conversations/:id/stream/stop       → 204
//!
//! The SSE stream endpoint produces:
//!   - `Content-Type: text/event-stream`
//!   - the SPEC §4.9 event order: `message.start → message.delta* →
//!     {message.done | error} → done`

use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid as UuidType;

use crate::error::AppResult;
use crate::middleware::auth::UserContext;
use crate::services::ai::{
    begin_stream, create_conversation, delete_conversation, get_conversation, list_conversations,
    list_messages, patch_conversation, sse_body_stream, stop_stream, Conversation,
    CreateConversationInput, Message, PatchConversationInput, StreamInput,
};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/conversations", get(list_handler).post(create_handler))
        .route(
            "/conversations/:id",
            get(get_handler).patch(patch_handler).delete(delete_handler),
        )
        .route("/conversations/:id/messages", get(list_messages_handler))
        .route("/conversations/:id/stream", post(stream_handler))
        .route("/conversations/:id/stream/stop", post(stop_handler))
        .with_state(state)
}

fn parse_uuid(s: &str) -> AppResult<UuidType> {
    UuidType::parse_str(s).map_err(|_| crate::error::AppError::AuthTokenExpired)
}

// ---------------------------------------------------------------------------
// GET /ai/conversations?scene=&starred=
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ListQuery {
    scene: Option<String>,
    starred: Option<bool>,
}

async fn list_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let items = list_conversations(&state, user_id, q.scene.as_deref(), q.starred).await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

// ---------------------------------------------------------------------------
// POST /ai/conversations
// ---------------------------------------------------------------------------

async fn create_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateConversationInput>,
) -> AppResult<(StatusCode, Json<Conversation>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let conv = create_conversation(&state, user_id, input).await?;
    Ok((StatusCode::CREATED, Json(conv)))
}

// ---------------------------------------------------------------------------
// GET /ai/conversations/:id  (used by the FE to refresh title etc.)
// ---------------------------------------------------------------------------

async fn get_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Conversation>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let conv = get_conversation(&state, user_id, id).await?;
    Ok(Json(conv))
}

// ---------------------------------------------------------------------------
// PATCH /ai/conversations/:id
// ---------------------------------------------------------------------------

async fn patch_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchConversationInput>,
) -> AppResult<Json<Conversation>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let conv = patch_conversation(&state, user_id, id, input).await?;
    Ok(Json(conv))
}

// ---------------------------------------------------------------------------
// DELETE /ai/conversations/:id
// ---------------------------------------------------------------------------

async fn delete_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    delete_conversation(&state, user_id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// GET /ai/conversations/:id/messages?before_ts=
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct MessagesQuery {
    before_ts: Option<DateTime<Utc>>,
}

async fn list_messages_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Query(q): Query<MessagesQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let messages: Vec<Message> = list_messages(&state, user_id, id, q.before_ts, None).await?;
    Ok(Json(serde_json::json!({ "items": messages })))
}

// ---------------------------------------------------------------------------
// POST /ai/conversations/:id/stream
// ---------------------------------------------------------------------------

async fn stream_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<StreamInput>,
) -> AppResult<Response> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let state_arc = Arc::new(state);
    let sse_rx = begin_stream(state_arc.clone(), user_id, id, input).await?;
    let body_stream = sse_body_stream(sse_rx);
    let body = Body::from_stream(body_stream);

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));

    Ok((StatusCode::OK, headers, body).into_response())
}

// ---------------------------------------------------------------------------
// POST /ai/conversations/:id/stream/stop
// ---------------------------------------------------------------------------

async fn stop_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    stop_stream(&state, user_id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uuid_rejects_garbage() {
        let err = parse_uuid("nope");
        assert!(err.is_err());
    }
}
