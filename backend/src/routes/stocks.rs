//! 个股路由。
//!
//! 所有端点先校验 `:code`(不合法直接返回 400 `validation.required`);
//! `/api/v1/stocks/:code` 需要有效 JWT,因为 `is_watchlisted` 标志
//! 需要按调用者 scope。
//!
//! 其它端点(kline,intraday,fundamentals)同样受保护,要求登录。
//! 路由挂在 `/stocks` 下,位于 `routes::api_v1::protected` 内,以下
//! 路径相对该 mount。

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize as SerdeDeserialize;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::market::{Fundamentals, IntradayPoint, KlineResponse};
use crate::services::kline::{self, KlineService};
use crate::services::stocks::{self, StockDetail};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/:code", get(detail))
        .route("/:code/kline", get(kline))
        .route("/:code/intraday", get(intraday))
        .route("/:code/fundamentals", get(fundamentals))
        .with_state(state)
}

// ---------------------------------------------------------------------------

#[derive(SerdeDeserialize)]
struct KlineQuery {
    period: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

async fn detail(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<StockDetail>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let user_id = uuid::Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)?;
    let mut redis = state.redis.clone();
    let svc = stocks::make_service(&state);
    let detail = svc.detail(&code, user_id, redis.as_mut()).await?;
    Ok(Json(detail))
}

/// `GET /stocks/:code/kline?period=&from=&to=`
async fn kline(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(q): Query<KlineQuery>,
) -> AppResult<Json<KlineResponse>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let period = q.period.as_deref().unwrap_or("day");
    let mut redis = state.redis.clone();
    let metrics = state.kline_metrics.clone();
    let svc = KlineService {
        market: &state.market,
        metrics,
    };
    let resp = svc
        .compute(
            &code,
            period,
            q.from.as_deref(),
            q.to.as_deref(),
            redis.as_mut(),
        )
        .await?;
    Ok(Json(resp))
}

async fn intraday(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> AppResult<Json<Vec<IntradayPoint>>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let svc = stocks::make_service(&state);
    let points = svc.intraday(&code).await?;
    Ok(Json(points))
}

async fn fundamentals(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> AppResult<Json<Fundamentals>> {
    if !stocks::is_valid_code(&code) {
        return Err(AppError::ValidationRequired);
    }
    let svc = stocks::make_service(&state);
    let f = svc.fundamentals(&code).await?;
    Ok(Json(f))
}
