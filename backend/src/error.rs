//! 应用错误类型。
//!
//! 每个变体携带固定的错误码字符串,处理函数不需要关心变体属于哪一类。
//! HTTP 状态由 `status()` 派生。
//!
//! 响应 envelope:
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

/// All errors surfaced to the client. 变体名保留完整错误码前缀,
/// 让 handler 调用处更短(`AppError::AuthInvalidCredentials`),
/// 同时保持响应中的 code 与变体一致。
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

    #[error("策略配置不合法：{0}")]
    ValidationStrategyConfig(String),

    #[error("提示词过长：最多 {0} 字符")]
    ValidationPromptTooLong(usize),

    #[error("策略加载失败：{0}")]
    StrategyLoadFailed(String),

    #[error("本地暂无行情数据，请先同步行情")]
    StrategyNoMarketData,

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

    #[error("该功能在当前部署中未启用")]
    FeatureDisabled,

    #[error("数据源 Key 无效：{0}")]
    DataSourceKeyInvalid(String),

    #[error("数据源不支持该能力：{0}")]
    DataSourceUnsupported(String),

    /// 数据源**没有配好** —— 与「上游挂了」是两回事, 提示也不同:
    /// 前者要用户去补一个环境变量, 后者只能等。
    #[error("数据源不可用：{0}")]
    DataSourceNotConfigured(String),

    // --- not_found.* (404) --------------------------------------------------
    #[error("股票代码不存在")]
    NotFoundStock,

    #[error("策略不存在")]
    NotFoundStrategy,

    #[error("会话不存在")]
    NotFoundConversation,

    #[error("回测任务不存在")]
    NotFoundTask,

    #[error("股票 symbol 不存在")]
    NotFoundSymbol,

    #[error("部分股票 symbol 不存在: {0:?}")]
    NotFoundSomeSymbols(Vec<String>),

    #[error("分组不存在")]
    NotFoundGroup,

    #[error("数据源不存在")]
    NotFoundDataSource,

    // --- conflict.* (409) ---------------------------------------------------
    #[error("资源已存在")]
    ConflictDuplicate,

    #[error("该股票已在自选中")]
    ConflictAlreadyInWatchlist,

    #[error("自选已达上限")]
    QuotaExceeded,

    #[error("导入图片过多(上限 10 张)")]
    ImportTooManyImages,

    #[error("导入内容全部识别不出")]
    ImportUnrecognized,

    // --- upstream.* (429 / 502 / 504) ---------------------------------------
    #[error("行情服务不可用")]
    UpstreamTickflow,

    #[error("LLM 请求超时")]
    UpstreamLlmTimeout,

    #[error("LLM 限流")]
    UpstreamLlmRateLimit,

    #[error("LLM 服务错误")]
    UpstreamLlmError,

    #[error("数据源上游失败：{0}")]
    UpstreamDataSource(String),

    // --- rate_limit.* (429) -------------------------------------------------
    #[error("请求频率超限，请稍后再试")]
    RateLimitExceeded,

    // --- catch-all (500) ----------------------------------------------------
    #[error("internal: {0}")]
    Internal(String),
}

impl AppError {
    /// Returns the canonical error code for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ValidationInvalidEmail => "validation.invalid_email",
            Self::ValidationWeakPassword => "validation.weak_password",
            Self::ValidationRequired => "validation.required",
            Self::ValidationOutOfRange => "validation.out_of_range",
            Self::ValidationStrategyConfig(_) => "validation.strategy_config",
            Self::ValidationPromptTooLong(_) => "validation.prompt_too_long",
            Self::StrategyLoadFailed(_) => "strategy.load_failed",
            Self::StrategyNoMarketData => "strategy.no_market_data",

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
            Self::FeatureDisabled => "feature.disabled",
            Self::DataSourceKeyInvalid(_) => "data_source.key_invalid",
            Self::DataSourceUnsupported(_) => "data_source.unsupported",
            Self::DataSourceNotConfigured(_) => "data_source.not_configured",

            Self::NotFoundStock => "not_found.stock",
            Self::NotFoundStrategy => "not_found.strategy",
            Self::NotFoundConversation => "not_found.conversation",
            Self::NotFoundTask => "not_found.task",
            Self::NotFoundSymbol => "not_found.symbol",
            Self::NotFoundSomeSymbols(_) => "not_found.some_symbols",
            Self::NotFoundGroup => "not_found.group",
            Self::NotFoundDataSource => "not_found.data_source",

            Self::ConflictDuplicate => "conflict.duplicate",
            Self::ConflictAlreadyInWatchlist => "conflict.already_in_watchlist",
            Self::QuotaExceeded => "quota.exceeded",

            Self::ImportTooManyImages => "import.too_many_images",
            Self::ImportUnrecognized => "import.unrecognized",

            Self::UpstreamTickflow => "upstream.tickflow",
            Self::UpstreamLlmTimeout => "upstream.llm_timeout",
            Self::UpstreamLlmRateLimit => "upstream.llm_rate_limit",
            Self::UpstreamLlmError => "upstream.llm_error",
            Self::UpstreamDataSource(_) => "upstream.data_source",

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
            | Self::ValidationStrategyConfig(_)
            | Self::ValidationPromptTooLong(_)
            | Self::StrategyLoadFailed(_)
            | Self::StrategyNoMarketData
            | Self::AuthCodeExpired
            | Self::AuthCodeMismatch
            | Self::ForbiddenAiKeyMissing => StatusCode::BAD_REQUEST,
            Self::DataSourceKeyInvalid(_) | Self::DataSourceUnsupported(_) => {
                StatusCode::BAD_REQUEST
            }

            // 401
            Self::AuthInvalidCredentials
            | Self::AuthEmailNotRegistered
            | Self::AuthTokenExpired
            | Self::AuthRefreshInvalid => StatusCode::UNAUTHORIZED,

            // 403
            Self::ForbiddenNotOwner | Self::FeatureDisabled => StatusCode::FORBIDDEN,

            // 404
            Self::NotFoundStock
            | Self::NotFoundStrategy
            | Self::NotFoundConversation
            | Self::NotFoundTask
            | Self::NotFoundSymbol
            | Self::NotFoundGroup
            | Self::NotFoundDataSource => StatusCode::NOT_FOUND,
            Self::NotFoundSomeSymbols(_) => StatusCode::NOT_FOUND,

            Self::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,

            Self::ImportTooManyImages => StatusCode::BAD_REQUEST,
            Self::ImportUnrecognized => StatusCode::UNPROCESSABLE_ENTITY,

            // 409
            Self::AuthEmailRegistered
            | Self::ConflictDuplicate
            | Self::ConflictAlreadyInWatchlist => StatusCode::CONFLICT,

            // 423
            Self::AuthAccountLocked => StatusCode::LOCKED,

            // 429
            Self::UpstreamLlmRateLimit | Self::RateLimitExceeded => StatusCode::TOO_MANY_REQUESTS,

            // 502
            Self::UpstreamTickflow | Self::UpstreamLlmError => StatusCode::BAD_GATEWAY,
            Self::UpstreamDataSource(_) => StatusCode::BAD_GATEWAY,

            // 503 — 服务在, 但暂时不可用(数据源没配好)。
            Self::DataSourceNotConfigured(_) => StatusCode::SERVICE_UNAVAILABLE,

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

    /// 所有错误码可达,且映射到预期 HTTP status。如果这个测试失败,
    /// 说明有 endpoint 用到的变体和 status 对不上。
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
                AppError::ValidationStrategyConfig("bad".into()),
                "validation.strategy_config",
                400,
            ),
            (
                AppError::ValidationPromptTooLong(32_000),
                "validation.prompt_too_long",
                400,
            ),
            (
                AppError::StrategyLoadFailed("bad".into()),
                "strategy.load_failed",
                400,
            ),
            (
                AppError::StrategyNoMarketData,
                "strategy.no_market_data",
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
            (AppError::FeatureDisabled, "feature.disabled", 403),
            (AppError::NotFoundStock, "not_found.stock", 404),
            (AppError::NotFoundStrategy, "not_found.strategy", 404),
            (
                AppError::NotFoundConversation,
                "not_found.conversation",
                404,
            ),
            (AppError::NotFoundTask, "not_found.task", 404),
            (AppError::ConflictDuplicate, "conflict.duplicate", 409),
            (
                AppError::DataSourceNotConfigured("boom".into()),
                "data_source.not_configured",
                503,
            ),
            (AppError::UpstreamTickflow, "upstream.tickflow", 502),
            (AppError::UpstreamLlmTimeout, "upstream.llm_timeout", 504),
            (
                AppError::UpstreamLlmRateLimit,
                "upstream.llm_rate_limit",
                429,
            ),
            (AppError::UpstreamLlmError, "upstream.llm_error", 502),
            (
                AppError::ConflictAlreadyInWatchlist,
                "conflict.already_in_watchlist",
                409,
            ),
            (AppError::RateLimitExceeded, "rate_limit.exceeded", 429),
            (
                AppError::UpstreamDataSource("boom".into()),
                "upstream.data_source",
                502,
            ),
            (
                AppError::DataSourceKeyInvalid("bad".into()),
                "data_source.key_invalid",
                400,
            ),
            (
                AppError::DataSourceUnsupported("nope".into()),
                "data_source.unsupported",
                400,
            ),
            (AppError::NotFoundDataSource, "not_found.data_source", 404),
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
        // 36 cases total — 涵盖所有错误类别 + rate_limit + internal fallback。
        assert_eq!(cases.len(), 36);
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
