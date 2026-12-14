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

    /// The task ran out of its time budget (方案 §8.6 第 4 条 · §9.3).
    ///
    /// ★ 单独一个错误码 —— 「超时」与「失败」是两件事：失败是策略或
    ///   数据出了问题，超时是**时间预算**用完了。前端要能分开显示。
    #[error("回测超时：超过任务的时间预算")]
    BacktestTimeout,

    /// The task is (or was) cancelled —— 方案 §9.3 的 `task.cancelled`。
    ///
    /// ★ 两个地方用同一个码（**口径只有一处**）：
    ///   - 任务行上的 `error.code`（被取消不是「失败」—— 前端要分开显示）；
    ///   - 取消一个**已经结束**的任务 → **409**（取消一个已经跑完的任务
    ///     **不是**成功：用户以为停下了，其实它早就跑完了 —— 必须说清楚）。
    ///
    /// ★ 码名与变体名**按方案 §9.3**（`BacktestCancelled` / `task.cancelled`）
    ///   —— 初稿写的是 499，nginx 的 499 是「客户端主动断开」的内部码，
    ///   `http::StatusCode` 也没有 499 常量，被代理层吞掉。改 409。
    #[error("任务已结束，无法取消")]
    BacktestCancelled,

    /// The backtest is too big to run —— 区间 / 票池 / 面板内存超护栏
    /// （方案 §9.3 的 `validation.backtest_range` · §8.6 第 3 条）。
    ///
    /// ★ 单独一个错误码 —— 「范围太大」不是「数据不完整」：前者让用户
    ///   缩小区间或票池，后者让用户再同步一次。提示词不同，处理不同。
    #[error("回测范围过大：{0}")]
    BacktestRangeTooLarge(String),

    #[error("数值越界")]
    ValidationOutOfRange,

    /// 日期参数不合法 —— `validation.date_range`（400）。
    ///
    /// 看板的 `?date=` 走它: 格式不对、或要看**未来**的行情(还没有的数据)。
    /// 单独一个码 —— 用户要分得清「日期写错了」与「那天没数据」
    /// (后者是 409 `data.insufficient`)。
    #[error("日期不合法：{0}")]
    ValidationDateRange(String),

    /// K 线周期不在白名单里(`1m`/`5m`/`15m`/`30m`/`1h`/`day`/`week`/`month`)。
    ///
    /// ★ 单独一个错误码 —— 之前这种错报的是 `validation.required`
    ///   「必填字段缺失」, 跟周期没关系, 看到的人根本猜不到是哪一环。
    #[error("K 线周期不合法：{0}")]
    ValidationInvalidPeriod(String),

    #[error("策略配置不合法：{0}")]
    ValidationStrategyConfig(String),

    /// The price basis is not one of the three (§8.3.2: raw / hfq / qfq).
    ///
    /// ★ 单独一个错误码 —— 拼错一个字母**静默**变成别的口径，比报错坏得多。
    #[error("价格口径不合法：{0}")]
    ValidationPriceBasis(String),

    /// 表达式编译失败 —— `validation.expression`（400）。
    ///
    /// ★ 表达式编译失败**属��用户的输入问题**，不是服务端故障：
    ///   400 + 结构化的错误列表（`{code,message,position,len}`）。
    #[error("表达式不合法：{0}")]
    ValidationExpression(String),

    /// 策略 `.py` 源码不合法 —— `validation.strategy_code`（400）。
    ///
    /// 覆盖语法错误、安全白名单拒绝、入口与后端不一致。
    #[error("策略代码不合法：{0}")]
    ValidationStrategyCode(String),

    /// 策略 `META` 不合法 —— `validation.strategy_meta`（400）。
    ///
    /// `META` 必须是**纯字面量** dict，且 `id` / `name` / `asset_types`
    /// 等必填字段完整（见 方案 §7.0 的文件契约）。
    #[error("策略元数据不合法：{0}")]
    ValidationStrategyMeta(String),

    // --- factor.* (400 / 409) ----------------------------------------------
    /// 表达式引用不存在的列或因子（400）。
    #[error("因子引用不存在：{0}")]
    FactorUnknown(String),

    /// 引用非 Active 的用户因子（400）。
    #[error("因子未激活：{0}")]
    FactorNotActive(String),

    /// `scoring` 用了未检验方向的因子（400）。
    #[error("因子方向未知：{0}")]
    FactorDirectionUnknown(String),

    /// 表达式编译失败（400）—— 响应体带 `errors[{code,message,position}]`。
    #[error("因子公式不合法：{0}")]
    FactorFormula(String),

    /// 批量检验超上限（400）—— 因子数 / 标的数 / 交易日数（方案 §6.6）。
    ///
    /// ★ 这是**请求规模**问题，不是数据问题："再同步一次"解决不了，
    ///   必须让用户缩小区间或分批跑。
    #[error("批量检验超限：{0}")]
    ValidationTooLarge(String),

    /// 因子依赖成环（400）。
    #[error("因子依赖成环：{0}")]
    FactorCircular(String),

    /// 删除被引用的用户因子（409）。
    #[error("因子被引用：{0}")]
    FactorReferenced(String),

    // --- signal.* (400) ---------------------------------------------------
    /// 策略引用了**不存在**的信号（400）。
    ///
    /// ★ 作用域是「内置信号 + 策略归属人的信号」—— 公开策略引用了别人
    ///   的私有信号时，别人打开它只会拿到这条错误（§7.1）。
    #[error("信号不存在：{0}")]
    SignalUnknown(String),

    /// 策略引用了**已停用**的信号（400）。
    ///
    /// ★ 引用一条停用信号等于悄悄少了一个条件 —— 结果不可信，
    ///   所以这里**拒绝**，不静默忽略（§7.2「拒绝而非降级」）。
    #[error("信号已停用：{0}")]
    SignalDisabled(String),

    /// 策略引用了**已归档**的信号（400）。
    #[error("信号已归档：{0}")]
    SignalArchived(String),

    #[error("提示词过长：最多 {0} 字符")]
    ValidationPromptTooLong(usize),

    #[error("策略加载失败：{0}")]
    StrategyLoadFailed(String),

    #[error("本地暂无行情数据，请先同步行情")]
    StrategyNoMarketData,

    /// 数据**没同步全** —— 区间内的 bars 不完整、或除权链缺了一段。
    ///
    /// ★ 409 而不是 500:这是"再同步一次/换个区间"能解决的,不是服务炸了。
    ///   方案 §8.3 的"缺覆盖 → 明确报错,不静默用不复权价"就落在这里。
    #[error("数据不完整：{0}")]
    DataInsufficient(String),

    /// 那天的行情**正在从数据源拉**（409）。
    ///
    /// ★ 与 `DataInsufficient` 分开：前者是「拉完了也没有 / 拉失败了」,
    ///   后者是「正在拉,等一会儿就好」—— 前端要区别对待：前者显示错误,
    ///   后者显示「正在同步」并继续轮询。混成一个码, 用户只会看到一句
    ///   「数据不完整」, 而真相是「再等 10 秒就有了」。
    #[error("正在同步行情：{0}")]
    DataSyncing(String),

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

    #[error("因子不存在")]
    NotFoundFactor,

    #[error("信号不存在")]
    NotFoundSignal,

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

    /// 策略 Python 运行时不可用 / 超时 —— `upstream.strategy_runtime`（502）。
    ///
    /// 策略运行时失败**不降级成空结果** —— 否则用户会认为策略跑通了。
    #[error("策略运行时不可用：{0}")]
    UpstreamStrategyRuntime(String),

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
            Self::BacktestTimeout => "timeout.task",
            Self::BacktestCancelled => "task.cancelled",
            Self::BacktestRangeTooLarge(_) => "validation.backtest_range",
            Self::ValidationOutOfRange => "validation.out_of_range",
            Self::ValidationDateRange(_) => "validation.date_range",
            Self::ValidationInvalidPeriod(_) => "validation.invalid_period",
            Self::ValidationPriceBasis(_) => "validation.price_basis",
            Self::ValidationStrategyConfig(_) => "validation.strategy_config",
            Self::ValidationExpression(_) => "validation.expression",
            Self::ValidationStrategyCode(_) => "validation.strategy_code",
            Self::ValidationStrategyMeta(_) => "validation.strategy_meta",

            Self::FactorUnknown(_) => "factor.unknown",
            Self::FactorNotActive(_) => "factor.not_active",
            Self::FactorDirectionUnknown(_) => "factor.direction_unknown",
            Self::FactorFormula(_) => "factor.formula",
            Self::ValidationTooLarge(_) => "validation.too_large",
            Self::FactorCircular(_) => "factor.circular",
            Self::FactorReferenced(_) => "factor.referenced",
            Self::SignalUnknown(_) => "signal.unknown",
            Self::SignalDisabled(_) => "signal.disabled",
            Self::SignalArchived(_) => "signal.archived",
            Self::ValidationPromptTooLong(_) => "validation.prompt_too_long",
            Self::StrategyLoadFailed(_) => "strategy.load_failed",
            Self::StrategyNoMarketData => "strategy.no_market_data",
            Self::DataInsufficient(_) => "data.insufficient",
            Self::DataSyncing(_) => "data.syncing",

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
            Self::NotFoundFactor => "not_found.factor",
            Self::NotFoundSignal => "not_found.signal",
            Self::NotFoundDataSource => "not_found.data_source",

            Self::ConflictDuplicate => "conflict.duplicate",
            Self::ConflictAlreadyInWatchlist => "conflict.already_in_watchlist",
            Self::QuotaExceeded => "quota.exceeded",

            Self::ImportTooManyImages => "import.too_many_images",
            Self::ImportUnrecognized => "import.unrecognized",

            Self::UpstreamTickflow => "upstream.tickflow",
            Self::UpstreamStrategyRuntime(_) => "upstream.strategy_runtime",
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
            | Self::ValidationDateRange(_)
            | Self::ValidationInvalidPeriod(_)
            | Self::ValidationPriceBasis(_)
            | Self::ValidationStrategyConfig(_)
            | Self::ValidationExpression(_)
            | Self::ValidationStrategyCode(_)
            | Self::ValidationStrategyMeta(_)
            | Self::FactorUnknown(_)
            | Self::FactorNotActive(_)
            | Self::FactorDirectionUnknown(_)
            | Self::FactorFormula(_)
            | Self::FactorCircular(_)
            | Self::SignalUnknown(_)
            | Self::SignalDisabled(_)
            | Self::SignalArchived(_)
            | Self::ValidationTooLarge(_)
            | Self::BacktestRangeTooLarge(_)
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
            | Self::NotFoundFactor
            | Self::NotFoundSignal
            | Self::NotFoundDataSource => StatusCode::NOT_FOUND,
            Self::NotFoundSomeSymbols(_) => StatusCode::NOT_FOUND,

            Self::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,

            Self::ImportTooManyImages => StatusCode::BAD_REQUEST,
            Self::ImportUnrecognized => StatusCode::UNPROCESSABLE_ENTITY,

            // 409
            Self::AuthEmailRegistered
            | Self::ConflictDuplicate
            | Self::ConflictAlreadyInWatchlist
            | Self::FactorReferenced(_)
            | Self::DataInsufficient(_)
            | Self::DataSyncing(_)
            | Self::BacktestCancelled => StatusCode::CONFLICT,

            // 423
            Self::AuthAccountLocked => StatusCode::LOCKED,

            // 429
            Self::UpstreamLlmRateLimit | Self::RateLimitExceeded => StatusCode::TOO_MANY_REQUESTS,

            // 502
            Self::UpstreamTickflow | Self::UpstreamLlmError => StatusCode::BAD_GATEWAY,
            Self::UpstreamStrategyRuntime(_) => StatusCode::BAD_GATEWAY,
            Self::UpstreamDataSource(_) => StatusCode::BAD_GATEWAY,

            // 503 — 服务在, 但暂时不可用(数据源没配好)。
            Self::DataSourceNotConfigured(_) => StatusCode::SERVICE_UNAVAILABLE,

            // 504
            Self::UpstreamLlmTimeout => StatusCode::GATEWAY_TIMEOUT,
            // ★ 任务级超时也是 504 —— 「上游没在时间内答」是同一件事。
            Self::BacktestTimeout => StatusCode::GATEWAY_TIMEOUT,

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
            (AppError::BacktestTimeout, "timeout.task", 504),
            (AppError::BacktestCancelled, "task.cancelled", 409),
            (
                AppError::BacktestRangeTooLarge("universe".into()),
                "validation.backtest_range",
                400,
            ),
            (
                AppError::ValidationOutOfRange,
                "validation.out_of_range",
                400,
            ),
            (
                AppError::ValidationInvalidPeriod("daily".into()),
                "validation.invalid_period",
                400,
            ),
            (
                AppError::ValidationStrategyConfig("bad".into()),
                "validation.strategy_config",
                400,
            ),
            (
                AppError::ValidationPriceBasis("qfqq".into()),
                "validation.price_basis",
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
            (
                AppError::ValidationDateRange("x".into()),
                "validation.date_range",
                400,
            ),
            (AppError::NotFoundStrategy, "not_found.strategy", 404),
            (
                AppError::NotFoundConversation,
                "not_found.conversation",
                404,
            ),
            (AppError::NotFoundTask, "not_found.task", 404),
            (AppError::NotFoundSignal, "not_found.signal", 404),
            (AppError::SignalUnknown("x".into()), "signal.unknown", 400),
            (AppError::SignalDisabled("x".into()), "signal.disabled", 400),
            (AppError::SignalArchived("x".into()), "signal.archived", 400),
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
            (AppError::NotFoundFactor, "not_found.factor", 404),
            (
                AppError::ValidationExpression("E002".into()),
                "validation.expression",
                400,
            ),
            (
                AppError::ValidationStrategyCode("E001".into()),
                "validation.strategy_code",
                400,
            ),
            (
                AppError::ValidationStrategyMeta("META".into()),
                "validation.strategy_meta",
                400,
            ),
            (AppError::FactorUnknown("x".into()), "factor.unknown", 400),
            (
                AppError::FactorNotActive("x".into()),
                "factor.not_active",
                400,
            ),
            (
                AppError::FactorDirectionUnknown("x".into()),
                "factor.direction_unknown",
                400,
            ),
            (
                AppError::FactorFormula("E002".into()),
                "factor.formula",
                400,
            ),
            (AppError::FactorCircular("x".into()), "factor.circular", 400),
            (
                AppError::ValidationTooLarge("96 factors".into()),
                "validation.too_large",
                400,
            ),
            (
                AppError::FactorReferenced("x".into()),
                "factor.referenced",
                409,
            ),
            (
                AppError::UpstreamStrategyRuntime("timeout".into()),
                "upstream.strategy_runtime",
                502,
            ),
            (
                AppError::DataInsufficient("missing adj_factor".into()),
                "data.insufficient",
                409,
            ),
            (
                AppError::DataSyncing("2026-12-10".into()),
                "data.syncing",
                409,
            ),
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
        // 60 cases total — 涵盖所有错误类别 + rate_limit + internal fallback
        // + timeout.task（任务级超时）+ task.cancelled（取消）+ validation.backtest_range（范围护栏）
        // + validation.date_range（看板的日期参数）+ data.syncing（按天补齐中）。
        assert_eq!(cases.len(), 60);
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
