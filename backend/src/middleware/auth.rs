//! JWT bearer-token authentication middleware.
//!
//! Parses `Authorization: Bearer <token>`, verifies HS256 against
//! `AppConfig::jwt_secret`, and stores the resulting `UserContext` in the
//! request extensions for downstream handlers. Tokens issued before the
//! `auth.token_expired` cutoff surface that exact error; tokens with
//! invalid signature → `auth.refresh_invalid` style error (401).
//!
//! Endpoints that require auth wrap themselves in [`from_fn_with_state`].
//! Health + auth endpoints opt out by sitting outside the protected scope.

use axum::{
    extract::{Request, State},
    http::header::AUTHORIZATION,
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // user_id (uuid)
    pub exp: i64,    // unix seconds
    pub iat: i64,
    pub typ: String, // "access" or "refresh"
    pub jti: String, // unique token id (uuid) — blacklisted on logout
}

/// Per-request auth context attached via `Extension`. Handlers get it via
/// `Extension<UserContext>`.
#[derive(Debug, Clone)]
pub struct UserContext {
    pub user_id: String,
    pub token_type: String,
}

/// Middleware factory: verifies the bearer token. On failure responds with
/// the appropriate SPEC §4.2 error envelope; on success runs the inner
/// service with `UserContext` installed in `extensions`.
pub async fn middleware(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    match extract_and_verify(&state, &req) {
        Ok(ctx) => {
            req.extensions_mut().insert(ctx);
            next.run(req).await
        }
        Err(err) => err.into_response(),
    }
}

fn extract_and_verify(state: &AppState, req: &Request) -> Result<UserContext, AppError> {
    let header = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::AuthTokenExpired)?;

    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .ok_or(AppError::AuthTokenExpired)?
        .trim();

    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_required_spec_claims(&["exp", "sub"]);

    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &validation,
    )
    .map_err(|_| AppError::AuthTokenExpired)?;

    if data.claims.typ != "access" {
        return Err(AppError::AuthRefreshInvalid);
    }

    Ok(UserContext {
        user_id: data.claims.sub,
        token_type: data.claims.typ,
    })
}

/// Convenience helper for handlers that want to fetch the resolved user context.
pub fn user_from(req: &Request) -> Result<&UserContext, AppError> {
    req.extensions()
        .get::<UserContext>()
        .ok_or(AppError::AuthTokenExpired)
}

/// Helper to mint a JWT for tests / Issue #3 (register/login).
pub fn parse_token(
    secret: &str,
    user_id: &str,
    ttl: std::time::Duration,
    token_type: &str,
) -> Result<String, AppError> {
    use jsonwebtoken::{encode, EncodingKey, Header};
    use uuid::Uuid;

    let now = chrono::Utc::now().timestamp();
    let exp = now + ttl.as_secs() as i64;
    let claims = Claims {
        sub: user_id.to_owned(),
        iat: now,
        exp,
        typ: token_type.to_owned(),
        jti: Uuid::new_v4().to_string(),
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(format!("jwt: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request as HttpRequest, StatusCode};
    use axum::middleware::from_fn_with_state;
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use tower::ServiceExt;

    async fn handler(
        axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    ) -> Json<serde_json::Value> {
        Json(json!({ "user_id": ctx.user_id }))
    }

    fn build_router(state: AppState) -> Router {
        Router::new()
            .route("/me", get(handler))
            .layer(from_fn_with_state(state, middleware))
    }

    #[tokio::test]
    async fn rejects_missing_authorization_header() {
        let state = AppState::dummy();
        let app = build_router(state);

        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rejects_bad_signature() {
        let state = AppState::dummy();
        // Mismatched secret.
        let bad = parse_token(
            "this-is-a-different-secret-and-shall-be-long-enough",
            "user-123",
            std::time::Duration::from_secs(60),
            "access",
        )
        .unwrap();

        let app = build_router(state);
        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/me")
                    .header(AUTHORIZATION, format!("Bearer {bad}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn accepts_valid_access_token_and_attaches_user_context() {
        let state = AppState::dummy();
        let user_id = "11111111-1111-1111-1111-111111111111";
        let token = parse_token(
            &state.config.jwt_secret,
            user_id,
            std::time::Duration::from_secs(60),
            "access",
        )
        .unwrap();

        let app = build_router(state);
        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/me")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn rejects_refresh_token_used_as_access() {
        let state = AppState::dummy();
        let token = parse_token(
            &state.config.jwt_secret,
            "user-x",
            std::time::Duration::from_secs(60),
            "refresh",
        )
        .unwrap();

        let app = build_router(state);
        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/me")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
