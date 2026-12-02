//! AI 大盘复盘路由 —— 流式复盘 + 报告归档。
//!
//! 路由前缀: /api/v1/recap
//!
//! 端点:
//!   GET    /overview              市场总览（前端摘要条）
//!   POST   /stream                SSE 流式复盘
//!   GET    /prompt                复盘提示词（当前值 + 默认模板 + 固定红线）
//!   PUT    /prompt                保存自定义提示词（空内容 = 恢复默认）
//!   GET    /reports               历史报告列表
//!   POST   /reports               保存一条复盘报告
//!   DELETE /reports/{report_id}   删除一条复盘报告

use axum::{
    body::Body,
    extract::{Extension, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use chrono::NaiveDate;
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::services::ai::sse_body_stream;
use crate::services::market_overview::build_market_overview;
use crate::services::recap::{recap_stream, RecapPromptDto};
use crate::services::report_store::{self, NewRecapReport};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/overview", get(overview))
        .route("/stream", post(stream))
        .route("/prompt", get(get_prompt).put(put_prompt))
        .route("/reports", get(list_reports).post(save_report))
        .route("/reports/:id", delete(delete_report))
        .with_state(state)
}

fn parse_user_id(ctx: &UserContext) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)
}

fn parse_id(raw: &str) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(raw).map_err(|_| AppError::ValidationRequired)
}

/// `GET /api/v1/recap/overview?as_of=YYYY-MM-DD`
#[derive(Deserialize)]
struct OverviewQuery {
    as_of: Option<String>,
}

async fn overview(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let as_of = match q.as_of.as_deref() {
        Some(raw) => Some(
            NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| AppError::ValidationRequired)?,
        ),
        None => None,
    };
    let ov = build_market_overview(&state, as_of).await?;
    Ok(Json(serde_json::json!(ov)))
}

/// `POST /api/v1/recap/stream`
#[derive(Deserialize)]
struct StreamRequest {
    as_of: Option<String>,
    #[serde(default)]
    focus: String,
}

async fn stream(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Json(input): Json<StreamRequest>,
) -> AppResult<Response> {
    if !state.config.feature_recap {
        return Err(AppError::FeatureDisabled);
    }
    let user_id = parse_user_id(&ctx)?;
    let as_of = match input.as_of.as_deref() {
        Some(raw) => Some(
            NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| AppError::ValidationRequired)?,
        ),
        None => None,
    };
    let focus = crate::services::prompt_focus::sanitize_focus(&input.focus);
    let rx = recap_stream(&state, user_id, as_of, &focus).await?;
    let body = Body::from_stream(sse_body_stream(rx));
    Ok(sse_response(body))
}

/// `GET /api/v1/recap/prompt`
///
/// 返回当前生效的可编辑提示词、默认模板与固定追加的红线。红线只读展示，
/// 保存时不接收前端的值，服务端永远用自己那份拼接。
async fn get_prompt(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    if !state.config.feature_recap {
        return Err(AppError::FeatureDisabled);
    }
    let user_id = parse_user_id(&ctx)?;
    let prompt = crate::services::recap::load_prompt(&state, user_id).await?;
    Ok(Json(serde_json::json!(RecapPromptDto::from(&prompt))))
}

/// `PUT /api/v1/recap/prompt`
#[derive(Deserialize)]
struct PutPromptRequest {
    /// `null`、缺省或空串都表示恢复默认。
    prompt: Option<String>,
}

async fn put_prompt(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Json(input): Json<PutPromptRequest>,
) -> AppResult<Json<serde_json::Value>> {
    if !state.config.feature_recap {
        return Err(AppError::FeatureDisabled);
    }
    let user_id = parse_user_id(&ctx)?;
    let saved =
        crate::services::recap::save_prompt(&state, user_id, input.prompt.as_deref()).await?;
    Ok(Json(serde_json::json!(RecapPromptDto::from(&saved))))
}

/// `GET /api/v1/recap/reports`
async fn list_reports(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let reports = report_store::list_recap_reports(&state.db, user_id).await?;
    Ok(Json(serde_json::json!({ "reports": reports })))
}

/// `POST /api/v1/recap/reports`
#[derive(Deserialize)]
struct SaveReportRequest {
    as_of: String,
    #[serde(default)]
    focus: String,
    content: String,
    #[serde(default)]
    summary: String,
    emotion_score: Option<i32>,
    #[serde(default)]
    emotion_label: String,
}

async fn save_report(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Json(input): Json<SaveReportRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let as_of = NaiveDate::parse_from_str(&input.as_of, "%Y-%m-%d")
        .map_err(|_| AppError::ValidationRequired)?;
    let report = report_store::save_recap_report(
        &state.db,
        user_id,
        NewRecapReport {
            as_of,
            focus: input.focus,
            content: input.content,
            summary: input.summary,
            emotion_score: input.emotion_score,
            emotion_label: input.emotion_label,
        },
    )
    .await?;
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

/// `DELETE /api/v1/recap/reports/{id}`
async fn delete_report(
    State(state): State<AppState>,
    Extension(ctx): Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_id(&id)?;
    let ok = report_store::delete_recap_report(&state.db, user_id, id).await?;
    if !ok {
        return Err(AppError::NotFoundConversation);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Build the SSE response headers shared by every streaming endpoint.
pub fn sse_response(body: Body) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    // Nginx must not buffer the stream — otherwise the deltas arrive in one
    // chunk at the end and the typewriter effect is lost.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    (StatusCode::OK, headers, body).into_response()
}
