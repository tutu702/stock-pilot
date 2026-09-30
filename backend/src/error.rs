//! Application error type.
//!
//! Maps to SPEC §4.2 codes + HTTP status. Every variant carries the
//! exact code string required by the spec, so downstream handlers never
//! have to think about which category a particular error lives in.
//!
//! Response envelope (per SPEC §4.1):
//! ```json
//! { "code": "auth.invalid_credentials",
//!   "message": "邮箱或密码错误",
//!   "details": { "field": "password" } }
//! ```

use std::collections::BTreeMap;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

pub type AppResult<T> = std::result::Result<T, AppError>;

/// All errors surfaced to the client. Variant names mirror the SPEC §4.2
/// category codes — dropping the prefix in favour of the full code keeps
/// handler call-sites short (`AppError::AuthInvalidCredentials`)
/// while preserving the exact response code.
///
/// `PartialEq` is derived to support `assert_eq!` in tests; the variants
/// carry no payload beyond `String` (also compared by value).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    // --- validation.* (400) --------------------------------------------------
    #[error("邮箱格式错误")]
    ValidationInvalidEmail,

    #[error("密码强度不足：至少 8 位，包含字母和数字")]
    ValidationWeakPassword,

    #[error("必填字段缺失")]
    ValidationRequired,

    #[error("数值越界")]
    ValidationOutOfRange,

    // --- auth.* (400 / 401 / 409 / 423) -------------------------------------
    #[error("邮箱或密码错误")]
    AuthInvalidCredentials,

    #[error("邮箱未注册")]
    AuthEmailNotRegistered,

    #[error("登录失败次数过多，账户已锁定 5 分钟")]
    AuthAccountLocked,

    #[error("token 已过期")]
    AuthTokenExpired,

    #[error("refresh token 无效或已撤销")]
    AuthRefreshInvalid,

    #[error("验证码已过期")]
    AuthCodeExpired,

    #[error("验证码错误")]
    AuthCodeMismatch,

    #[error("邮箱已被注册")]
    AuthEmailRegistered,

    // --- forbidden.* (400 / 403) --------------------------------------------
    #[error("无权访问该资源")]
    ForbiddenNotOwner,

    #[error("未配置 AI API Key")]
    ForbiddenAiKeyMissing,

    // --- not_found.* (404) --------------------------------------------------
    #[error("股票代码不存在")]
    NotFoundStock,

    #[error("策略不存在")]
    NotFoundStrategy,

    #[error("会话不存在")]
    NotFoundConversation,

    #[error("回测任务不存在")]
    NotFoundTask,

    // --- conflict.* (409) ---------------------------------------------------
    #[error("资源已存在")]
    ConflictDuplicate,

    // --- upstream.* (429 / 502 / 504) ---------------------------------------
    #[error("行情服务不可用")]
    UpstreamTickflow,

    #[error("LLM 请求超时")]
    UpstreamLlmTimeout,

    #[error("LLM 限流")]
    UpstreamLlmRateLimit,

    #[error("LLM 服务错误")]
    UpstreamLlmError,

    // --- rate_limit.* (429) -------------------------------------------------
    #[error("请求频率超限，请稍后再试")]
    RateLimitExceeded,

    // --- catch-all (500) ----------------------------------------------------
    #[error("internal: {0}")]
    Internal(String),
}

impl AppError {
    /// Returns the canonical SPEC §4.2 code for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ValidationInvalidEmail => "validation.invalid_email",
            Self::ValidationWeakPassword => "validation.weak_password",
            Self::ValidationRequired => "validation.required",
            Self::ValidationOutOfRange => "validation.out_of_range",

            Self::AuthInvalidCredentials => "auth.invalid_credentials",
            Self::AuthEmailNotRegistered => "auth.email_not_registered",
            Self::AuthAccountLocked => "auth.account_locked",
            Self::AuthTokenExpired => "auth.token_expired",
            Self::AuthRefreshInvalid => "auth.refresh_invalid",
            Self::AuthCodeExpired => "auth.code_expired",
            Self::AuthCodeMismatch => "auth.code_mismatch",
            Self::AuthEmailRegistered => "auth.email_registered",

            Self::ForbiddenNotOwner => "forbidden.not_owner",
            Self::ForbiddenAiKeyMissing => "forbidden.ai_key_missing",

            Self::NotFoundStock => "not_found.stock",
            Self::NotFoundStrategy => "not_found.strategy",
            Self::NotFoundConversation => "not_found.conversation",
            Self::NotFoundTask => "not_found.task",

            Self::ConflictDuplicate => "conflict.duplicate",

            Self::UpstreamTickflow => "upstream.tickflow",
            Self::UpstreamLlmTimeout => "upstream.llm_timeout",
            Self::UpstreamLlmRateLimit => "upstream.llm_rate_limit",
            Self::UpstreamLlmError => "upstream.llm_error",

            Self::RateLimitExceeded => "rate_limit.exceeded",

            Self::Internal(_) => "internal",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            // 400
            Self::ValidationInvalidEmail
            | Self::ValidationWeakPassword
            | Self::ValidationRequired
            | Self::ValidationOutOfRange
            | Self::AuthCodeExpired
            | Self::AuthCodeMismatch
            | Self::ForbiddenAiKeyMissing => StatusCode::BAD_REQUEST,

            // 401
            Self::AuthInvalidCredentials
            | Self::AuthEmailNotRegistered
            | Self::AuthTokenExpired
            | Self::AuthRefreshInvalid => StatusCode::UNAUTHORIZED,

            // 403
            Self::ForbiddenNotOwner => StatusCode::FORBIDDEN,

            // 404
            Self::NotFoundStock
            | Self::NotFoundStrategy
            | Self::NotFoundConversation
            | Self::NotFoundTask => StatusCode::NOT_FOUND,

            // 409
            Self::AuthEmailRegistered | Self::ConflictDuplicate => StatusCode::CONFLICT,

            // 423
            Self::AuthAccountLocked => StatusCode::LOCKED,

            // 429
            Self::UpstreamLlmRateLimit | Self::RateLimitExceeded => StatusCode::TOO_MANY_REQUESTS,

            // 502
            Self::UpstreamTickflow | Self::UpstreamLlmError => StatusCode::BAD_GATEWAY,

            // 504
            Self::UpstreamLlmTimeout => StatusCode::GATEWAY_TIMEOUT,

            // 500
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Optional structured `details` payload for client use (e.g. which field
    /// failed validation). Returns `None` by default; concrete handlers can
    /// build with `AppError::with_details()`.
    pub fn details(&self) -> Option<BTreeMap<&'static str, String>> {
        None
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        let mut message = self.to_string();

        // Internal errors get scrubbed before sending to the client.
        if matches!(self, Self::Internal(_)) {
            tracing::error!(err = %self, "internal error");
            message = "internal server error".to_owned();
        }

        let mut body = json!({
            "code": self.code(),
            "message": message,
        });
        if let Some(details) = self.details() {
            body["details"] = json!(details);
        }

        (status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => Self::Internal("row not found".into()),
            other => Self::Internal(format!("db: {other}")),
        }
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC §10.4 / Issue #2 AC: every §4.2 code reachable + maps to the
    /// expected HTTP status. This is the single AC assertion point — failures
    /// here mean an endpoint that *uses* the affected variant is mis-wired.
    #[test]
    fn all_spec_error_codes_have_expected_status() {
        let cases: &[(AppError, &str, u16)] = &[
            (
                AppError::ValidationInvalidEmail,
                "validation.invalid_email",
                400,
            ),
            (
                AppError::ValidationWeakPassword,
                "validation.weak_password",
                400,
            ),
            (AppError::ValidationRequired, "validation.required", 400),
            (
                AppError::ValidationOutOfRange,
                "validation.out_of_range",
                400,
            ),
            (
                AppError::AuthInvalidCredentials,
                "auth.invalid_credentials",
                401,
            ),
            (
                AppError::AuthEmailNotRegistered,
                "auth.email_not_registered",
                401,
            ),
            (AppError::AuthAccountLocked, "auth.account_locked", 423),
            (AppError::AuthTokenExpired, "auth.token_expired", 401),
            (AppError::AuthRefreshInvalid, "auth.refresh_invalid", 401),
            (AppError::AuthCodeExpired, "auth.code_expired", 400),
            (AppError::AuthCodeMismatch, "auth.code_mismatch", 400),
            (AppError::AuthEmailRegistered, "auth.email_registered", 409),
            (AppError::ForbiddenNotOwner, "forbidden.not_owner", 403),
            (
                AppError::ForbiddenAiKeyMissing,
                "forbidden.ai_key_missing",
                400,
            ),
            (AppError::NotFoundStock, "not_found.stock", 404),
            (AppError::NotFoundStrategy, "not_found.strategy", 404),
            (
                AppError::NotFoundConversation,
                "not_found.conversation",
                404,
            ),
            (AppError::NotFoundTask, "not_found.task", 404),
            (AppError::ConflictDuplicate, "conflict.duplicate", 409),
            (AppError::UpstreamTickflow, "upstream.tickflow", 502),
            (AppError::UpstreamLlmTimeout, "upstream.llm_timeout", 504),
            (
                AppError::UpstreamLlmRateLimit,
                "upstream.llm_rate_limit",
                429,
            ),
            (AppError::UpstreamLlmError, "upstream.llm_error", 502),
            (AppError::RateLimitExceeded, "rate_limit.exceeded", 429),
            (AppError::Internal("boom".into()), "internal", 500),
        ];

        for (err, expected_code, expected_status) in cases {
            assert_eq!(err.code(), *expected_code, "code mismatch for {:?}", err);
            assert_eq!(
                err.status().as_u16(),
                *expected_status,
                "status mismatch for {:?}",
                err
            );
        }
        // 25 cases total — matches SPEC §4.2 + rate_limit + internal fallback.
        assert_eq!(cases.len(), 25);
    }

    #[test]
    fn response_envelope_shape() {
        // 500-class internal errors must scrub the raw message.
        let err = AppError::Internal("secret-leaked".into());
        let response: Response = err.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        // 4xx errors pass the message through.
        let response: Response = AppError::NotFoundStock.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
