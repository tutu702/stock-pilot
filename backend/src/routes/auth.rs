//! Auth HTTP routes.
//!
//! Endpoints per SPEC §4.3:
//!  - POST /auth/register
//!  - POST /auth/login
//!  - POST /auth/refresh
//!  - POST /auth/logout
//!
//! All four are public (no JWT required); logout is idempotent and tolerates
//! invalid input (returns 204 regardless so callers can call it safely).
//!
//! Layering: these routes sit **inside** the generic rate-limit scope but
//! **outside** the auth middleware (we can't require a token on register).
//! Login applies its own per-email 5/5min rate-limit (see services::auth).

use axum::{extract::State, http::StatusCode, Json, Router};
use axum::routing::post;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::services::{auth as svc, verify_code as code_svc};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/refresh", post(refresh))
        .route("/logout", post(logout))
        .route("/verify-code", post(verify_code))
        .route("/forgot-password", post(forgot_password))
        .with_state(state)
}

// ---- Handlers --------------------------------------------------------------

async fn register(
    State(state): State<AppState>,
    Json(input): Json<svc::RegisterInput>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let (user, tokens) = svc::register(&state, input).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "user": user,
            "access_token": tokens.access_token,
            "refresh_token": tokens.refresh_token,
            "access_expires_in": tokens.access_expires_in,
            "refresh_expires_in": tokens.refresh_expires_in,
        })),
    ))
}

async fn login(
    State(state): State<AppState>,
    Json(input): Json<svc::LoginInput>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let (user, tokens) = svc::login(&state, input).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "user": user,
            "access_token": tokens.access_token,
            "refresh_token": tokens.refresh_token,
            "access_expires_in": tokens.access_expires_in,
            "refresh_expires_in": tokens.refresh_expires_in,
        })),
    ))
}

/// `POST /auth/verify-code` — mint a 6-digit code and store it in Redis.
/// `purpose=register` refuses emails that already have an account
/// (409 `auth.email_registered`); `purpose=reset` refuses emails that
/// don't (400 `auth.email_not_registered`).
///
/// Rate-limited to ≤ 1 / min / email and ≤ 10 / day / email — excess returns
/// `RateLimitExceeded` (429, code `rate_limit.exceeded`).
async fn verify_code(
    State(state): State<AppState>,
    Json(input): Json<svc::VerifyCodeInput>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let purpose = match input.purpose.as_str() {
        "register" => {
            code_svc::check_email_unregistered(&state, &input.email).await?;
            code_svc::Purpose::Register
        }
        "reset" => {
            code_svc::check_email_registered(&state, &input.email).await?;
            code_svc::Purpose::Reset
        }
        other => {
            return Err(AppError::ValidationRequired);
        }
    };

    let expires_in = code_svc::issue(&state, &input.email, purpose).await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "expires_in": expires_in })),
    ))
}

/// `POST /auth/forgot-password` — consume a `purpose=reset` code + write the
/// new bcrypt hash. Returns 200.
async fn forgot_password(
    State(state): State<AppState>,
    Json(input): Json<svc::ForgotPasswordInput>,
) -> AppResult<StatusCode> {
    svc::forgot_password(&state, input).await?;
    Ok(StatusCode::OK)
}

async fn refresh(
    State(state): State<AppState>,
    Json(input): Json<svc::RefreshInput>,
) -> AppResult<Json<Value>> {
    let tokens = svc::refresh(&state, input).await?;
    Ok(Json(json!({
        "access_token": tokens.access_token,
        "refresh_token": tokens.refresh_token,
        "access_expires_in": tokens.access_expires_in,
        "refresh_expires_in": tokens.refresh_expires_in,
    })))
}

/// Logout is idempotent. We accept either a refresh token in the body or
/// require the access token via the bearer header (Issue #3 spec says
/// refresh token in body). Invalid input returns 204 so callers can always
/// safely fire-and-forget.
async fn logout(
    State(state): State<AppState>,
    Json(input): Json<Option<svc::RefreshInput>>,
) -> AppResult<StatusCode> {
    if let Some(input) = input {
        // Best-effort: ignore errors so logout is always idempotent.
        let _ = svc::logout(&state, input).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- Owner-only guard for downstream endpoints ----------------------------

/// Helper for handlers that need to enforce ownership (used by Issue #10
/// watchlist, Issue #14 strategy, etc.). Returns the user context if
/// present, or `forbidden.not_owner` if missing.
#[allow(dead_code)]
pub fn require_owner(ctx: &UserContext, owner_id: &str) -> AppResult<()> {
    if ctx.user_id != owner_id {
        Err(AppError::ForbiddenNotOwner)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_owner_rejects_mismatch() {
        let ctx = UserContext {
            user_id: "u1".into(),
            token_type: "access".into(),
        };
        assert!(require_owner(&ctx, "u1").is_ok());
        assert_eq!(
            require_owner(&ctx, "u2"),
            Err(AppError::ForbiddenNotOwner)
        );
    }
}
