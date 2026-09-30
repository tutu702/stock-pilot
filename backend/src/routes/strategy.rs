//! Strategy HTTP routes — Issue #14 (SPEC §4.7).
//!
//! Endpoints (relative to the `/api/v1/strategies` mount):
//!   GET    /?owner=me|public                  → { items: Strategy[] }
//!   POST   /                                  → Strategy (201)
//!   GET    /:id                               → StrategyDetail
//!   PUT    /:id                               → Strategy
//!   DELETE /:id                               → 204
//!   POST   /:id/star | /unstar                → StarCountResponse
//!   POST   /:id/run                           → StrategyRunResult
//!
//! Built-in strategies are protected from edit / delete (built-in →
//! `forbidden.not_owner`). Star + run still work for built-ins.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid as UuidType;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::strategy::{
    CreateStrategyInput, RunStrategyInput, StarCountResponse, Strategy, StrategyDetail,
    StrategyRunResult, UpdateStrategyInput,
};
use crate::services::strategy as svc;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_handler).post(create_handler))
        .route(
            "/:id",
            get(get_handler).put(put_handler).delete(delete_handler),
        )
        .route("/:id/star", post(star_handler))
        .route("/:id/unstar", post(unstar_handler))
        .route("/:id/run", post(run_handler))
        .with_state(state)
}

fn parse_uuid(s: &str) -> AppResult<UuidType> {
    UuidType::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

// GET /api/v1/strategies?owner=me|public
#[derive(Deserialize)]
struct ListQuery {
    owner: Option<String>,
}

async fn list_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let items = svc::list_strategies(&state.db, user_id, q.owner.as_deref()).await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

async fn create_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(input): Json<CreateStrategyInput>,
) -> AppResult<(StatusCode, Json<Strategy>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let s = svc::create_strategy(&state.db, user_id, input).await?;
    Ok((StatusCode::CREATED, Json(s)))
}

async fn get_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StrategyDetail>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let s = svc::get_strategy(&state.db, user_id, id).await?;
    Ok(Json(s))
}

async fn put_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<UpdateStrategyInput>,
) -> AppResult<Json<Strategy>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let s = svc::update_strategy(&state.db, user_id, id, input).await?;
    Ok(Json(s))
}

async fn delete_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    svc::delete_strategy(&state.db, user_id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn star_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StarCountResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let r = svc::star_strategy(&state.db, user_id, id).await?;
    Ok(Json(r))
}

async fn unstar_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StarCountResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let r = svc::unstar_strategy(&state.db, user_id, id).await?;
    Ok(Json(r))
}

async fn run_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
    Query(q): Query<RunQuery>,
    Json(input): Json<RunStrategyInput>,
) -> AppResult<Json<StrategyRunResult>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let id = parse_uuid(&id)?;
    let r = svc::run_strategy(
        &state.db,
        &*state.market,
        user_id,
        id,
        input.params,
        q.date.or(input.date),
    )
    .await?;
    Ok(Json(r))
}

#[derive(Deserialize)]
struct RunQuery {
    date: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uuid_rejects_garbage() {
        assert!(parse_uuid("nope").is_err());
    }
}
