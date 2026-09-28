//! Application error type.
//!
//! Maps cleanly to SPEC §4.2 error codes + HTTP status. Subsequent issues
//! (auth, market, AI, ...) attach finer-grained codes via `.with_code(...)`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

pub type AppResult<T> = std::result::Result<T, AppError>;

/// All errors that can surface from a route handler.
///
/// Coarse-grained on purpose — Issue #3+ introduces typed sub-errors
/// (`AuthError`, `MarketError`, ...) that wrap `AppError` and override
/// the code. Until then, each variant carries a SPEC §4.2 category prefix.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("validation: {0}")]
    Validation(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("upstream: {0}")]
    Upstream(String),

    #[error("internal: {0}")]
    Internal(String),
}

impl AppError {
    /// SPEC §4.2 category code. Fine-grained codes (e.g. `auth.invalid_credentials`)
    /// are produced by typed wrappers in later issues that override this method.
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Validation(_) => "validation",
            AppError::NotFound(_) => "not_found",
            AppError::Forbidden(_) => "forbidden",
            AppError::Conflict(_) => "conflict",
            AppError::Upstream(_) => "upstream",
            AppError::Internal(_) => "internal",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            AppError::Validation(_) => StatusCode::BAD_REQUEST,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Forbidden(_) => StatusCode::FORBIDDEN,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Upstream(_) => StatusCode::BAD_GATEWAY,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        // Internals get scrubbed so we never leak internals to the client.
        let message = if matches!(self, AppError::Internal(_)) {
            tracing::error!(err = %self, "internal error");
            "internal server error".to_owned()
        } else {
            self.to_string()
        };

        let body = Json(json!({
            "code": self.code(),
            "message": message,
        }));

        (status, body).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => AppError::NotFound("row not found".into()),
            other => AppError::Internal(format!("db: {other}")),
        }
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_becomes_400_with_validation_prefix() {
        let e = AppError::Validation("bad input".into());
        assert_eq!(e.status(), StatusCode::BAD_REQUEST);
        assert_eq!(e.code(), "validation");
    }

    #[test]
    fn not_found_becomes_404_with_not_found_prefix() {
        let e = AppError::NotFound("stock".into());
        assert_eq!(e.status(), StatusCode::NOT_FOUND);
        assert_eq!(e.code(), "not_found");
    }

    #[test]
    fn forbidden_becomes_403() {
        let e = AppError::Forbidden("not owner".into());
        assert_eq!(e.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn conflict_becomes_409() {
        let e = AppError::Conflict("duplicate".into());
        assert_eq!(e.status(), StatusCode::CONFLICT);
    }

    #[test]
    fn upstream_becomes_502() {
        let e = AppError::Upstream("tickflow down".into());
        assert_eq!(e.status(), StatusCode::BAD_GATEWAY);
    }

    #[test]
    fn internal_is_scrubbed_for_client() {
        // Don't leak raw "boom" to the client.
        let response: Response = AppError::Internal("boom".into()).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn sqlx_row_not_found_becomes_404() {
        let e: AppError = sqlx::Error::RowNotFound.into();
        assert_eq!(e.status(), StatusCode::NOT_FOUND);
    }
}
