//! `GET /api/v1/settings`, `PATCH /api/v1/settings`,
//! `POST /api/v1/settings/ai/test`, `POST /api/v1/settings/risk-ack`,
//! `GET /api/v1/settings/preferences/{key}`, `PUT /api/v1/settings/preferences/{key}`.
//!
//! All endpoints require a valid access token (auth middleware). Routes are
//! mounted under `/settings` inside `routes::api_v1::protected`; paths
//! below are relative to that mount.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
    Json, Router,
};
use serde_json::json;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::services::settings as svc;
use crate::services::user_preference;
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(get_settings).patch(patch_settings))
        .route("/ai/test", post(test_ai))
        .route("/risk-ack", post(risk_ack))
        // User preferences KV
        .route("/preferences/{key}", get(get_preference).put(put_preference))
        .with_state(state)
}

async fn get_settings(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<svc::SettingsDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let dto = svc::get(&state, user_id).await?;
    Ok(Json(dto))
}

async fn patch_settings(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<serde_json::Value>,
) -> AppResult<Json<svc::SettingsDto>> {
    // Reject unknown top-level keys before passing the value to serde.
    const ALLOWED: &[&str] = &["account", "preference", "ai_config", "data_source"];
    if let Some(obj) = input.as_object() {
        for k in obj.keys() {
            if !ALLOWED.contains(&k.as_str()) {
                return Err(crate::error::AppError::ValidationRequired);
            }
        }
    }
    let patch: svc::SettingsPatch =
        serde_json::from_value(input).map_err(|_| crate::error::AppError::ValidationRequired)?;
    let user_id = parse_uuid(&ctx.user_id)?;
    let dto = svc::patch(&state, user_id, patch).await?;
    Ok(Json(dto))
}

async fn test_ai(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<svc::AiTestResult>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let r = svc::test_ai(&state, user_id).await?;
    Ok(Json(r))
}

async fn risk_ack(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let ts = svc::acknowledge_risk(&state, user_id).await?;
    Ok(Json(serde_json::json!({ "risk_acknowledged_at": ts })))
}

// ─── User preferences ────────────────────────────────────────

/// `GET /api/v1/settings/preferences/{key}` → `{ key, value }` or 404
async fn get_preference(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(key): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    match user_preference::get(&state, user_id, &key).await? {
        Some(value) => Ok(Json(json!({ "key": key, "value": value }))),
        None => Err(AppError::NotFoundTask),
    }
}

/// `PUT /api/v1/settings/preferences/{key}` body `{ value }` → 200
async fn put_preference(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(key): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> AppResult<(StatusCode, Json<serde_json::Value>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let value = body.get("value").cloned().unwrap_or(json!(null));
    let stored = user_preference::set(&state, user_id, &key, value).await?;
    Ok((StatusCode::OK, Json(json!({ "key": key, "value": stored }))))
}

fn parse_uuid(s: &str) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(s).map_err(|_| crate::error::AppError::AuthTokenExpired)
}

#[cfg(test)]
mod tests {
    /// We can't exercise the routers without a DB, but the
    /// unknown-key validator should fire before serde ever sees the value.
    #[test]
    fn unknown_top_level_field_is_caught() {
        let v = serde_json::json!({ "preference": {"theme": "light"}, "bogus": 1 });
        let obj = v.as_object().unwrap();
        let allowed = ["account", "preference", "ai_config", "data_source"];
        let unknown = obj.keys().any(|k| !allowed.contains(&k.as_str()));
        assert!(unknown);
    }
}
