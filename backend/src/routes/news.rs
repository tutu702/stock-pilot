//! HTTP routes for news — Issue #17 (SPEC §4.10).
//!
//! Mounted at `/news` inside `routes::api_v1::protected`. All endpoints
//! require a valid access token except list/detail (still gated by the
//! per-user rate-limit middleware).

use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::news::{
    CreateSubscriptionRequest, NewsCategory, NewsDetailDto, NewsListResponse,
    SubscriptionListResponse,
};
use crate::services::news as svc;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    // ★ 路径是**相对**的 —— 这个路由在 `api_v1` 里被 `nest("/news")` 挂载。
    //   写绝对路径会变成 `/api/v1/news/news/...` → 前端 404。
    Router::new()
        .route("/", get(list_handler))
        .route("/:id", get(detail_handler))
        .route(
            "/subscriptions",
            post(create_subscription_handler).get(list_subscriptions_handler),
        )
        .route("/subscriptions/:id", delete(delete_subscription_handler))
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
    Query(q): Query<ListQuery>,
) -> AppResult<Json<NewsListResponse>> {
    let category = match q.category.as_deref() {
        Some(c) => Some(NewsCategory::from_str(c)?),
        None => None,
    };
    let resp = svc::list_news(
        &state.db,
        category,
        q.page.unwrap_or(1),
        q.page_size.unwrap_or(20),
    )
    .await?;
    Ok(Json(resp))
}

async fn detail_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<NewsDetailDto>> {
    let id = Uuid::parse_str(&id).map_err(|_| AppError::ValidationRequired)?;
    let resp = svc::get_news(&state.db, id).await?;
    Ok(Json(resp))
}

async fn create_subscription_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<CreateSubscriptionRequest>,
) -> AppResult<Json<crate::models::news::NewsSubscriptionDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let sub = svc::create_subscription(&state.db, user_id, req).await?;
    Ok(Json(sub))
}

async fn list_subscriptions_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
) -> AppResult<Json<SubscriptionListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let resp = svc::list_subscriptions(&state.db, user_id).await?;
    Ok(Json(resp))
}

async fn delete_subscription_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<axum::http::StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let sub_id = Uuid::parse_str(&id).map_err(|_| AppError::ValidationRequired)?;
    svc::delete_subscription(&state.db, user_id, sub_id).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

// ── Helpers ───────────────────────────────────────────────────────────

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}
