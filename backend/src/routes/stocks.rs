//! 个股路由。
//!
//! 所有端点先校验 `:code`(不合法直接返回 400 `validation.required`);
//! `/api/v1/stocks/:code` 需要有效 JWT,因为 `is_watchlisted` 标志
//! 需要按调用者 scope。
//!
//! 其它端点(kline,intraday,fundamentals,levels)同样受保护,要求登录。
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
use crate::models::codes;
use crate::models::levels::LevelsResponse;
use crate::models::market::{Fundamentals, IntradayPoint, KlineResponse};
use crate::services::kline::{self, KlineService};
use crate::services::levels::{self, LevelsService, DEFAULT_DAYS};
use crate::services::stocks::{self, StockDetail};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/:code", get(detail))
        .route("/:code/kline", get(kline))
        .route("/:code/intraday", get(intraday))
        .route("/:code/fundamentals", get(fundamentals))
        .route("/:code/levels", get(levels_route))
        .with_state(state)
}

// ---------------------------------------------------------------------------

#[derive(SerdeDeserialize)]
struct KlineQuery {
    period: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

#[derive(SerdeDeserialize)]
struct LevelsQuery {
    /// Number of trading days the analysis window covers.
    days: Option<u32>,
    /// First trading day of the window (`YYYY-MM-DD`).
    from: Option<String>,
    /// Last trading day of the window (`YYYY-MM-DD`).
    to: Option<String>,
}

#[derive(SerdeDeserialize)]
struct IntradayQuery {
    /// Trading day to load — `YYYY-MM-DD` in CST. Defaults to the latest
    /// session.
    date: Option<String>,
}

async fn detail(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<StockDetail>> {
    let Some(code) = codes::normalize(&code) else {
        return Err(AppError::ValidationRequired);
    };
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
    let Some(code) = codes::normalize(&code) else {
        return Err(AppError::ValidationRequired);
    };
    let period = q.period.as_deref().unwrap_or("day");
    let mut redis = state.redis.clone();
    let metrics = state.kline_metrics.clone();
    let svc = KlineService {
        market: &state.market,
        metrics,
    };
    // The turnover rate needs the free-float share count.
    let shares = stocks::float_shares(&state.market, &code.symbol, redis.as_mut()).await;
    let resp = svc
        .compute(
            &code,
            period,
            q.from.as_deref(),
            q.to.as_deref(),
            shares,
            redis.as_mut(),
        )
        .await?;
    Ok(Json(resp))
}

/// `GET /stocks/:code/intraday?date=YYYY-MM-DD`
async fn intraday(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(q): Query<IntradayQuery>,
) -> AppResult<Json<Vec<IntradayPoint>>> {
    let Some(code) = codes::normalize(&code) else {
        return Err(AppError::ValidationRequired);
    };
    let svc = stocks::make_service(&state);
    let mut redis = state.redis.clone();
    let points = match q.date.as_deref() {
        Some(date) => svc.intraday_on(&code, date, redis.as_mut()).await?,
        None => svc.intraday(&code).await?,
    };
    Ok(Json(points))
}

async fn fundamentals(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> AppResult<Json<Fundamentals>> {
    let Some(code) = codes::normalize(&code) else {
        return Err(AppError::ValidationRequired);
    };
    let svc = stocks::make_service(&state);
    let mut redis = state.redis.clone();
    let f = svc.fundamentals(&code, redis.as_mut()).await?;
    Ok(Json(f))
}

/// `GET /stocks/:code/levels?days=250`
///
/// The key price levels — 成交密集区 / 枢轴点 / 前高前低 / 布林带 /
/// Keltner 三档 / ATR 通道 / 缺口 / 斐波那契 / 整数关口 — plus the band
/// curves the chart draws over the candles.
async fn levels_route(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(q): Query<LevelsQuery>,
) -> AppResult<Json<LevelsResponse>> {
    let Some(code) = codes::normalize(&code) else {
        return Err(AppError::ValidationRequired);
    };
    let days = q.days.unwrap_or(DEFAULT_DAYS);
    let mut redis = state.redis.clone();
    let svc = LevelsService {
        market: &state.market,
        metrics: state.kline_metrics.clone(),
        profiles: &state.profiles,
    };
    let resp = svc
        .compute(
            &code,
            days,
            q.from.as_deref(),
            q.to.as_deref(),
            redis.as_mut(),
        )
        .await?;
    Ok(Json(resp))
}
