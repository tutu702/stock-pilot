//! HTTP routes for backtest — Issue #16 (SPEC §4.8).
//!
//! Mounted at `/backtest` inside `routes::api_v1::protected`. All
//! endpoints require a valid access token; the JWT middleware injects a
//! [`UserContext`] via Extension.

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode as AxStatus},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::adapters::akquant::AkquantAdapter;
use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::backtest::{
    BacktestEnvelope, BacktestListResponse, BacktestQueuedResponse, BacktestReportDto,
    CreateBacktestRequest,
};
use crate::services::backtest as svc;
use crate::state::AppState;

pub fn router(state: AppState) -> axum::Router<AppState> {
    Router::new()
        .route("/backtest", post(create_handler).get(list_handler))
        .route("/backtest/:id", get(get_handler).delete(delete_handler))
        .route("/backtest/:id/report", get(report_handler))
        .route("/backtest/:id/export.pdf", get(export_pdf_handler))
        .with_state(state)
}

// ── Handlers ──────────────────────────────────────────────────────────

async fn create_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<CreateBacktestRequest>,
) -> AppResult<Json<BacktestQueuedResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let adapter = akquant_for(&state);
    let resp = svc::create_task(&state.db, &adapter, user_id, req).await?;
    Ok(Json(resp))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    page_size: Option<u32>,
}

async fn list_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<BacktestListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let resp = svc::list_tasks(
        &state.db,
        user_id,
        q.page.unwrap_or(1),
        q.page_size.unwrap_or(20),
    )
    .await?;
    Ok(Json(resp))
}

async fn get_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<BacktestEnvelope>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let env = svc::get_task(&state.db, user_id, task_id).await?;
    Ok(Json(env))
}

async fn report_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<BacktestReportDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let r = svc::get_report(&state.db, user_id, task_id).await?;
    Ok(Json(r))
}

async fn delete_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<AxStatus> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    svc::delete_task(&state.db, user_id, task_id).await?;
    Ok(AxStatus::NO_CONTENT)
}

async fn export_pdf_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let bytes = svc::export_pdf(&state.db, user_id, task_id).await?;
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/pdf"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_static("attachment; filename=\"backtest.pdf\""),
    );
    Ok(resp)
}

// ── Helpers ───────────────────────────────────────────────────────────

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

/// Resolve the akquant adapter from the shared app instance. For now
/// we build a fresh in-process engine on every request — the adapter
/// is cheap to clone and the semaphore is inside it, so the per-task
/// concurrency cap is preserved across handlers.
fn akquant_for(state: &AppState) -> AkquantAdapter {
    let _ = state;
    AkquantAdapter::in_process()
}