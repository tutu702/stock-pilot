//! Market routes — Issue #7 (SPEC §4.4).
//!
//! Five public GET handlers that back the dashboard / P05 page:
//!   `GET /market/status`
//!   `GET /market/indices`
//!   `GET /market/stats`
//!   `GET /market/rank/:type`
//!   `GET /market/sectors?kind=&limit=`
//!
//! All four are JWT-protected (logged-in users only, per SPEC §7.1) and
//! tolerate upstream degradation: when the sampler has flipped the shared
//! [`MarketHealth`] to `Degraded`, the responses surface the cached last
//! value with `data_source: "degraded"` so the frontend can show the
//! "数据滞后" badge without going dark.
//!
//! The `rank/:type` handler validates `type ∈ {gainers, losers, volume}`
//! at the route boundary — bad types return `400 validation.required`
//! before we hit the upstream (AC §2).

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::market::{MarketStats, MarketStatus, RankResponse, SectorResponse};
use crate::services::market::{SectorKind, SectorService};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    // Routes are mounted under `/market` by `routes::api_v1::router`, so
    // we register the leaf paths only (matching the `auth` / `settings` /
    // `stocks` pattern). Adding a `/market` prefix here would produce
    // `/market/market/status` after the `.nest()` call.
    Router::new()
        .route("/status", get(status))
        .route("/indices", get(indices))
        .route("/stats", get(stats))
        .route("/rank/:type", get(rank))
        .route("/sectors", get(sectors))
        .with_state(state)
}

#[derive(Deserialize)]
struct RankQuery {
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
struct SectorsQuery {
    /// `all` | `industry` | `concept`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn status(State(state): State<AppState>) -> AppResult<Json<MarketStatus>> {
    // The status comes from whichever source currently serves the realtime
    // dataset — the routing table can change at runtime.
    let source = state
        .data_sources
        .resolve_required(Dataset::Realtime)
        .await?;
    match source.status().await {
        Ok(mut s) => {
            // The response tells the frontend which source answered.
            s.data_source = source.name().to_string();
            // Tag the response with our degraded flag so the dashboard
            // renders "数据滞后" without needing a separate /health probe.
            if state.market_health.current() == crate::adapters::tickflow::MarketHealth::Degraded {
                s.data_source = "degraded".into();
            }
            Ok(Json(s))
        }
        Err(e) => Err(e),
    }
}

async fn indices(State(state): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    let source = state
        .data_sources
        .resolve_required(Dataset::Indices)
        .await?;
    match source.indices().await {
        Ok(items) => Ok(Json(serde_json::json!({ "items": items }))),
        Err(e) => Err(e),
    }
}

async fn stats(State(state): State<AppState>) -> AppResult<Json<MarketStats>> {
    let source = state.data_sources.resolve_required(Dataset::Stats).await?;
    source.stats().await.map(Json)
}

async fn rank(
    State(state): State<AppState>,
    Path(rank_type): Path<String>,
    Query(q): Query<RankQuery>,
) -> AppResult<Json<RankResponse>> {
    // Validate the rank type at the route boundary. Unknown values return
    // 400 (SPEC §4.4 / Issue #7 AC §2) — no upstream round-trip wasted.
    //
    // 四个页签: 涨幅榜 / 跌幅榜 / 成交额榜(`amount`) / 换手率榜(`turnover`)。
    // `volume`(成交量榜)保留 —— 按成交量排, 与成交额榜不是一回事。
    if !is_valid_rank_type(&rank_type) {
        return Err(AppError::ValidationRequired);
    }
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let source = state.data_sources.resolve_required(Dataset::Rank).await?;
    // 排序与派生列都在服务层做 —— 口径只有一套, 不依赖上游返回的行序。
    let mut resp = crate::services::market::ranking(&source, &rank_type, limit, &state.db).await?;
    // 扶摇的快照不带名称 —— 依次从 Redis 缓存 / 本地维表 / 内存索引 /
    // 上游标的维表补齐(补不到就留空, 不编)。
    let mut redis = state.redis.clone();
    crate::services::market::fill_missing_names(
        &state.db,
        &state.instruments,
        &state.data_sources,
        redis.as_mut(),
        &mut resp.items,
    )
    .await;
    Ok(Json(resp))
}

/// 榜单类型的白名单 —— 路由边界的校验。
///
/// 四个页签: `gainers`(涨幅榜) / `losers`(跌幅榜) / `amount`(成交额榜) /
/// `turnover`(换手率榜); `volume`(成交量榜)保留备用。
fn is_valid_rank_type(raw: &str) -> bool {
    crate::models::market::RANK_TYPES.contains(&raw)
}

/// `GET /api/v1/market/sectors?kind=industry&limit=10`
///
/// The board (板块) ranking — the equal-weighted average change of every
/// board plus its strongest stock.
async fn sectors(
    State(state): State<AppState>,
    Query(q): Query<SectorsQuery>,
) -> AppResult<Json<SectorResponse>> {
    let kind = match q.kind.as_deref() {
        Some(raw) => SectorKind::parse(raw).ok_or(AppError::ValidationRequired)?,
        None => SectorKind::All,
    };
    let limit = q.limit.unwrap_or(10).clamp(1, 50);
    let mut redis = state.redis.clone();
    let svc = SectorService {
        resolver: &state.data_sources,
        db: &state.db,
        instruments: &state.instruments,
    };
    svc.ranking(kind, limit, redis.as_mut()).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rank_route_accepts_the_four_boards() {
        // 四个页签各对应一种榜单类型。
        for t in ["gainers", "losers", "amount", "turnover"] {
            assert!(is_valid_rank_type(t), "{t} should be accepted");
        }
        // 未知类型在路由边界就被拒(400), 不打上游。
        assert!(!is_valid_rank_type("nope"));
        assert!(!is_valid_rank_type(""));
    }
}
