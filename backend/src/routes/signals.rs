//! 信号库 HTTP 路由（方案 §10.3）。
//!
//! 端点（挂在 `/api/v1/signals`）：
//!   GET    /                → 信号目录（内置信号 + 当前用户的信号）
//!   GET    /options         → **可写字段 + 算子 + 分组**（前端与 AI 的唯一事实源）
//!   POST   /validate        → 表达式**编译期**校验（不落盘、不求值）
//!   POST   /                → 新建用户信号
//!   PATCH  /:id             → 更新用户信号
//!   DELETE /:id             → 删除用户信号
//!   POST   /:id/archive     → 归档
//!   POST   /:id/unarchive   → 取消归档
//!
//! ★ `/options` 与 `/validate` 放在 `/:id` **之前** —— 静态段优先，
//!   否则 `options` 会被当成信号 id。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::signal::{SignalDef, SignalInput};
use crate::services::strategy::signal;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_handler).post(create_handler))
        .route("/options", get(options_handler))
        .route("/validate", post(validate_handler))
        .route(
            "/:id",
            axum::routing::patch(update_handler).delete(delete_handler),
        )
        .route("/:id/archive", post(archive_handler))
        .route("/:id/unarchive", post(unarchive_handler))
        .with_state(state)
}

/// `GET /api/v1/signals` 的筛选参数。
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    /// 是否把**已归档**的信号也列出来。
    #[serde(default)]
    pub include_archived: Option<bool>,
}

/// 目录里的一条信号。
#[derive(Debug, serde::Serialize)]
pub struct SignalEntry {
    pub id: String,
    pub name: String,
    /// `entry` / `exit` / `both`。
    pub kind: String,
    pub enabled: bool,
    pub expression: String,
    /// `builtin` / `custom`。
    pub source: String,
    pub archived: bool,
}

/// 一条信号在响应里的形状。
fn entry(def: &SignalDef) -> SignalEntry {
    SignalEntry {
        id: def.id.clone(),
        name: def.name.clone(),
        kind: def.kind.as_str().to_string(),
        enabled: def.enabled,
        expression: def.expression.clone(),
        source: def.source.clone(),
        archived: def.archived,
    }
}

/// 当前请求的用户 id —— 没登录时是 `None`（内置信号仍然可见）。
fn user_id(user: &Option<axum::extract::Extension<UserContext>>) -> Option<Uuid> {
    let ctx = user.as_ref()?;
    Uuid::parse_str(&ctx.user_id).ok()
}

/// 写入类端点的用户 id —— **必须登录**。
fn require_uuid(ctx: &UserContext) -> AppResult<Uuid> {
    Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)
}

/// `GET /api/v1/signals` —— 内置信号 + 当前用户的信号。
async fn list_handler(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
    user: Option<axum::extract::Extension<UserContext>>,
) -> AppResult<Json<Value>> {
    let mut signals: Vec<SignalEntry> = signal::builtin().iter().map(entry).collect();
    if let Some(uid) = user_id(&user) {
        let include_archived = query.include_archived.unwrap_or(false);
        let owned = signal::list_user(&state.db, uid, include_archived).await?;
        signals.extend(owned.iter().map(entry));
    }
    Ok(Json(json!({ "signals": signals })))
}

/// `GET /api/v1/signals/options` —— 可写字段 + 算子 + 分组。
///
/// ★ 这是**前端与 AI 的唯一事实源**（方案 §10.3）：界面上能拖的字段、
///   能用的算子，都从这里来 —— 清单漂移一次，用户就会写出被闸门拒掉的代码。
async fn options_handler() -> Json<Value> {
    Json(signal::options())
}

/// `POST /api/v1/signals/validate` 的请求体。
#[derive(Debug, Deserialize)]
pub struct ValidateRequest {
    /// 表达式文本（Polars 风味子集）。
    pub expression: String,
}

/// `POST /api/v1/signals/validate` —— **只编译，不落盘**。
async fn validate_handler(Json(body): Json<ValidateRequest>) -> Json<Value> {
    match signal::compile_detailed(&body.expression) {
        Ok(_) => Json(json!({ "ok": true, "errors": [] })),
        Err(errors) => Json(json!({ "ok": false, "errors": errors })),
    }
}

/// `POST /api/v1/signals` —— 新建用户信号。
async fn create_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(body): Json<SignalInput>,
) -> AppResult<Json<Value>> {
    let uid = require_uuid(&ctx)?;
    let def = signal::create_user(&state.db, uid, &body).await?;
    Ok(Json(json!({ "signal": entry(&def) })))
}

/// `PATCH /api/v1/signals/:id` —— 更新用户信号。
async fn update_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(body): Json<SignalInput>,
) -> AppResult<Json<Value>> {
    let uid = require_uuid(&ctx)?;
    let def = signal::update_user(&state.db, uid, &id, &body).await?;
    Ok(Json(json!({ "signal": entry(&def) })))
}

/// `DELETE /api/v1/signals/:id` —— 删除用户信号。
async fn delete_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let uid = require_uuid(&ctx)?;
    signal::delete_user(&state.db, uid, &id).await?;
    Ok(Json(json!({ "ok": true })))
}

/// `POST /api/v1/signals/:id/archive` —— 归档。
async fn archive_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let uid = require_uuid(&ctx)?;
    let def = signal::set_archived(&state.db, uid, &id, true).await?;
    Ok(Json(json!({ "signal": entry(&def) })))
}

/// `POST /api/v1/signals/:id/unarchive` —— 取消归档。
async fn unarchive_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let uid = require_uuid(&ctx)?;
    let def = signal::set_archived(&state.db, uid, &id, false).await?;
    Ok(Json(json!({ "signal": entry(&def) })))
}
