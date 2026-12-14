//! Market routes — Issue #7 (SPEC §4.4).
//!
//! Six public GET handlers that back the dashboard / P05 page:
//!   `GET /market/status`
//!   `GET /market/indices`
//!   `GET /market/stats`
//!   `GET /market/rank/:type`
//!   `GET /market/sectors?kind=&limit=`
//!   `GET /market/trading-days?limit=`
//!   `GET /market/history/sync?date=`
//!
//! All of them are JWT-protected (logged-in users only, per SPEC §7.1) and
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
use chrono::NaiveDate;
use serde::Deserialize;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::market::{MarketStats, MarketStatus, RankResponse, SectorResponse, CST};
use crate::services::market::{SectorKind, SectorService};
use crate::services::market_history;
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
        .route("/trading-days", get(trading_days))
        .route("/history/sync", get(history_sync))
        .with_state(state)
}

#[derive(Deserialize)]
struct RankQuery {
    #[serde(default)]
    limit: Option<u32>,
    /// `YYYY-MM-DD` —— 看哪一天的行情。不给 = 实时(今天)。
    #[serde(default)]
    date: Option<String>,
}

#[derive(Deserialize)]
struct SectorsQuery {
    /// `all` | `industry` | `concept`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    /// `YYYY-MM-DD` —— 看哪一天的行情。不给 = 实时(今天)。
    #[serde(default)]
    date: Option<String>,
}

#[derive(Deserialize)]
struct DateQuery {
    /// `YYYY-MM-DD` —— 看哪一天的行情。不给 = 实时(今天)。
    #[serde(default)]
    date: Option<String>,
}

#[derive(Deserialize)]
struct LimitQuery {
    #[serde(default)]
    limit: Option<u32>,
}

/// 看板的日期参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardDay {
    /// 实时 —— 今天(或上游快照所属的那一档)。
    Live,
    /// 历史交易日 —— 从本地宽表取数。
    History(NaiveDate),
}

/// 解析看板的日期参数。
///
/// * 不给日期 / 给今天 ⇒ 实时行情(上游快照);
/// * 给过去的某一天 ⇒ 本地宽表的历史视图;
/// * 给未来或格式不对的日期 ⇒ 400 `validation.date_range`。
fn board_day(raw: Option<&str>) -> AppResult<BoardDay> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(BoardDay::Live);
    };
    let day = NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
        AppError::ValidationDateRange(format!("日期格式不合法：{raw}(应为 YYYY-MM-DD)"))
    })?;
    let today = chrono::Utc::now().with_timezone(&CST).date_naive();
    if day > today {
        return Err(AppError::ValidationDateRange(format!(
            "不能查看未来日期的行情：{day}"
        )));
    }
    if day == today {
        return Ok(BoardDay::Live);
    }
    Ok(BoardDay::History(day))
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

async fn indices(
    State(state): State<AppState>,
    Query(q): Query<DateQuery>,
) -> AppResult<Json<serde_json::Value>> {
    match board_day(q.date.as_deref())? {
        BoardDay::Live => {
            let source = state
                .data_sources
                .resolve_required(Dataset::Indices)
                .await?;
            match source.indices().await {
                Ok(items) => Ok(Json(serde_json::json!({ "items": items }))),
                Err(e) => Err(e),
            }
        }
        BoardDay::History(day) => {
            // 落到**有数据的交易日** —— 选了个周六 ⇒ 周五。
            let day = market_history::resolve_day(&state, day).await?;
            let items = market_history::indices(&state, day).await?;
            Ok(Json(serde_json::json!({
                "items": items,
                "as_of": day.to_string(),
            })))
        }
    }
}

async fn stats(
    State(state): State<AppState>,
    Query(q): Query<DateQuery>,
) -> AppResult<Json<MarketStats>> {
    match board_day(q.date.as_deref())? {
        BoardDay::Live => {
            let source = state.data_sources.resolve_required(Dataset::Stats).await?;
            source.stats().await.map(Json)
        }
        BoardDay::History(day) => {
            let day = market_history::resolve_day(&state, day).await?;
            market_history::stats(&state.db, day).await.map(Json)
        }
    }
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
    // 排序与派生列都在服务层做 —— 口径只有一套, 不依赖上游返回的行序。
    let mut resp = match board_day(q.date.as_deref())? {
        BoardDay::Live => {
            let source = state.data_sources.resolve_required(Dataset::Rank).await?;
            crate::services::market::ranking(&source, &rank_type, limit, &state.db).await?
        }
        BoardDay::History(day) => {
            let day = market_history::resolve_day(&state, day).await?;
            market_history::ranking(&state.db, day, &rank_type, limit).await?
        }
    };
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
    match board_day(q.date.as_deref())? {
        BoardDay::Live => {
            let svc = SectorService {
                resolver: &state.data_sources,
                db: &state.db,
                instruments: &state.instruments,
            };
            svc.ranking(kind, limit, redis.as_mut()).await.map(Json)
        }
        BoardDay::History(day) => {
            let day = market_history::resolve_day(&state, day).await?;
            market_history::sectors(&state, day, kind, limit, redis.as_mut())
                .await
                .map(Json)
        }
    }
}

/// `GET /api/v1/market/trading-days?limit=120`
///
/// 本地宽表覆盖的交易日 —— 日期选择器的边界, 也是「哪天有数据」的答案。
async fn trading_days(
    State(state): State<AppState>,
    Query(q): Query<LimitQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let limit = q.limit.unwrap_or(120).clamp(1, 800);
    let days = market_history::trading_days(&state.db, limit).await?;
    Ok(Json(serde_json::json!({
        "items": days.days.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
        "earliest": days.earliest.map(|d| d.to_string()),
        "latest": days.latest.map(|d| d.to_string()),
        // ★ 「今天」按**服务端**的 CST 算 —— 前端用浏览器本地时区算出来的
        //   「今天」可能跟行情的今天不是同一天(跨时区), 页头与日期选择器
        //   就会对不上。前端拿这一份当「今天」的**唯一**口径。
        "today": chrono::Utc::now().with_timezone(&CST).date_naive().to_string(),
    })))
}

/// `GET /api/v1/market/history/sync?date=YYYY-MM-DD`
///
/// 那天的行情**补齐进度** —— 前端轮询它。
///
/// ★ 为什么要有这个接口:上游限流下补全市场一天要一分多钟, 看板的
///   四个接口不能吊着等(连接占着、前端干等)。所以看板先回 409
///   `data.syncing`, 前端拿这个轻量接口问「好了没」。
///
/// ★ 状态:`ready`(能出数) · `syncing`(在拉) · `closed`(那天休市)
///   · `failed`(拉失败)。
async fn history_sync(
    State(state): State<AppState>,
    Query(q): Query<DateQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let Some(raw) = q.date.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(AppError::ValidationRequired);
    };
    let day = NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
        AppError::ValidationDateRange(format!("日期格式不合法：{raw}(应为 YYYY-MM-DD)"))
    })?;
    let today = chrono::Utc::now().with_timezone(&CST).date_naive();
    if day > today {
        return Err(AppError::ValidationDateRange(format!(
            "不能查看未来日期的行情：{day}"
        )));
    }
    // 今天 ⇒ 实时视图, 不需要补齐。
    if day == today {
        return Ok(Json(serde_json::json!({
            "date": day.to_string(),
            "status": "ready",
            "message": "实时行情",
            "bars": 0,
        })));
    }

    let outcome = crate::services::market_backfill::status_of(&state, day).await?;
    let (status, message, bars) = match outcome {
        crate::services::market_backfill::Backfill::Ready { bars } => {
            ("ready", format!("{day} 的行情已就绪"), bars)
        }
        crate::services::market_backfill::Backfill::NotATradingDay => {
            ("closed", format!("{day} 不是交易日"), 0)
        }
        crate::services::market_backfill::Backfill::Syncing => {
            ("syncing", format!("{day} 的行情正在从数据源同步"), 0)
        }
        crate::services::market_backfill::Backfill::Failed(msg) => ("failed", msg, 0),
    };
    Ok(Json(serde_json::json!({
        "date": day.to_string(),
        "status": status,
        "message": message,
        "bars": bars,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        chrono::Utc::now().with_timezone(&CST).date_naive()
    }

    #[test]
    fn no_date_means_the_live_board() {
        assert!(matches!(board_day(None), Ok(BoardDay::Live)));
        assert!(matches!(board_day(Some("")), Ok(BoardDay::Live)));
        assert!(matches!(board_day(Some("  ")), Ok(BoardDay::Live)));
    }

    #[test]
    fn today_means_the_live_board_too() {
        // 今天走实时 —— 本地宽表是**日更**的, 今天的行情在实时路径里。
        assert!(matches!(
            board_day(Some(&today().to_string())),
            Ok(BoardDay::Live)
        ));
    }

    #[test]
    fn a_past_date_asks_for_the_history() {
        let day = today() - chrono::Duration::days(3);
        match board_day(Some(&day.to_string())) {
            Ok(BoardDay::History(d)) => assert_eq!(d, day),
            other => panic!("expected the history view, got {other:?}"),
        }
    }

    #[test]
    fn a_future_or_malformed_date_is_rejected() {
        // 未来日期还没有数据 —— 400, 不许悄悄回落到「今天」。
        let future = today() + chrono::Duration::days(1);
        assert!(matches!(
            board_day(Some(&future.to_string())),
            Err(AppError::ValidationDateRange(_))
        ));
        assert!(matches!(
            board_day(Some("2026-12-32")),
            Err(AppError::ValidationDateRange(_))
        ));
        assert!(matches!(
            board_day(Some("12/09/2026")),
            Err(AppError::ValidationDateRange(_))
        ));
    }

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
