//! AI 个股分析路由 —— 流式四维分析 + 报告归档。
//!
//! 路由前缀: /api/v1/analysis/stock
//!
//! 端点:
//!   POST   /stream                SSE 流式分析
//!   GET    /reports               历史报告列表
//!   POST   /reports               保存一条报告
//!   DELETE /reports/{report_id}   删除一条报告

use axum::{
    body::Body,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::codes;
use crate::services::ai::sse_body_stream;
use crate::services::report_store::{self, NewStockAnalysisReport};
use crate::services::stock_analysis::analyze_stock_stream;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/stream", post(stream))
        .route("/reports", get(list_reports).post(save_report))
        .route("/reports/:id", delete(delete_report))
        .with_state(state)
}

fn parse_user_id(ctx: &UserContext) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)
}

/// `POST /api/v1/analysis/stock/stream`
#[derive(Deserialize)]
struct StreamRequest {
    code: String,
    #[serde(default)]
    focus: String,
}

async fn stream(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Json(input): Json<StreamRequest>,
) -> AppResult<Response> {
    let user_id = parse_user_id(&ctx)?;
    let Some(code) = codes::normalize(&input.code) else {
        return Err(AppError::ValidationRequired);
    };
    let focus = crate::services::prompt_focus::sanitize_focus(&input.focus);
    let rx = analyze_stock_stream(&state, user_id, &code, &focus).await?;
    let body = Body::from_stream(sse_body_stream(rx));
    Ok(crate::routes::recap::sse_response(body))
}

/// `GET /api/v1/analysis/stock/reports?code=600519`
#[derive(Deserialize)]
struct ReportsQuery {
    code: Option<String>,
}

async fn list_reports(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Query(q): Query<ReportsQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let code = q.code.as_deref().and_then(codes::normalize).map(|c| c.bare);
    let reports =
        report_store::list_stock_analysis_reports(&state.db, user_id, code.as_deref()).await?;
    Ok(Json(serde_json::json!({ "reports": reports })))
}

/// `POST /api/v1/analysis/stock/reports`
#[derive(Deserialize)]
struct SaveReportRequest {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    focus: String,
    content: String,
    #[serde(default)]
    summary: String,
    close: Option<f64>,
    #[serde(default)]
    levels: Option<serde_json::Value>,
}

async fn save_report(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Json(input): Json<SaveReportRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let Some(code) = codes::normalize(&input.code) else {
        return Err(AppError::ValidationRequired);
    };
    let report = report_store::save_stock_analysis_report(
        &state.db,
        user_id,
        NewStockAnalysisReport {
            code: code.bare,
            name: input.name,
            focus: input.focus,
            content: input.content,
            summary: input.summary,
            close: input.close,
            levels: input.levels,
        },
    )
    .await?;
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

/// `DELETE /api/v1/analysis/stock/reports/{id}`
async fn delete_report(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_user_id(&ctx)?;
    let id = uuid::Uuid::parse_str(&id).map_err(|_| AppError::ValidationRequired)?;
    let ok = report_store::delete_stock_analysis_report(&state.db, user_id, id).await?;
    if !ok {
        return Err(AppError::NotFoundConversation);
    }
    Ok(StatusCode::NO_CONTENT)
}
