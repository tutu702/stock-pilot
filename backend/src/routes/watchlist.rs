//! Watchlist HTTP routes.
//!
//! Endpoints:
//!   - GET `/enriched` — row-level enriched data
//!   - POST `/`, POST `/batch`, DELETE `/{id}`, DELETE `/`
//!   - POST `/{code}/top` — move to top
//!   - GET/POST `/groups`, PUT/DELETE `/groups/{id}` — group CRUD
//!   - PUT `/groups/reorder` — group reorder
//!   - POST `/groups/{id}/clear` — clear group
//!   - POST/DELETE `/groups/{gid}/members/{sym}` — group member add/remove
//!   - POST `/import-image`, POST `/import-csv`, POST `/import-codes`
//!   - GET `/ocr-status`

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post, put},
    Json, Router,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::watchlist::{
    BatchCreateWatchlistInput, CreateGroupInput, CreateWatchlistInput, EnrichedResponse,
    ImportResult, OcrStatus, PatchGroupInput, PatchWatchlistInput, ReorderGroupsInput, TabStat,
    WatchlistGroup, WatchlistItem, WatchlistListResponse,
};
use crate::services::daily_metrics::{self, DailyMetrics};
use crate::services::watchlist::WatchlistService;
use crate::state::AppState;

// ─── Query / Path DTOs ──────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct EnrichedQuery {
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub ext_columns: Option<String>,
}

/// `GET /api/v1/watchlist/group-stats`
///
/// Per-group member count and equal-weight average change, keyed by
/// `all` / `ungrouped` / group id. Powers the sidebar group sub-menu.
async fn group_stats(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<HashMap<String, TabStat>>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let stats = svc.group_stats(user_id).await?;
    Ok(Json(stats))
}

/// `GET /api/v1/watchlist/metrics?codes=600519,000636`
///
/// Per-symbol daily metrics (RSI14 / 60D momentum / volume ratio / signals)
/// for the given codes. Separate from `/enriched` so the hot, 5-second-TTL
/// enriched path stays a pure in-memory join — these need daily K-lines.
#[derive(Debug, Deserialize)]
pub struct MetricsQuery {
    /// Comma-separated 6-digit codes.
    pub codes: String,
}

// ─── helpers ────────────────────────────────────────────────────────

fn parse_user_id(ctx: &UserContext) -> AppResult<Uuid> {
    Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::AuthTokenExpired)
}

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::ValidationRequired)
}

pub fn make_service_mut(state: &AppState) -> WatchlistService<'_> {
    WatchlistService {
        db: &state.db,
        quotes: &state.quotes,
        redis: state.redis.clone(),
        resolver: &state.data_sources,
    }
}

// ─── handlers ───────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/enriched`
async fn enriched(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<EnrichedQuery>,
) -> AppResult<Json<EnrichedResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let ext: Vec<String> = q
        .ext_columns
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let resp = svc.enriched(user_id, q.group.as_deref(), &ext).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/watchlist/metrics?codes=600519,000636`
///
/// Daily-bar metrics for the given codes. Codes without a price history
/// (or whose upstream call failed) are simply absent from the map.
///
/// The response stays keyed by the 6-digit code the caller sent; the
/// upstream is queried with the exchange-prefixed symbol.
async fn metrics(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<MetricsQuery>,
) -> AppResult<Json<HashMap<String, DailyMetrics>>> {
    let user_id = parse_user_id(&ctx)?;
    let codes: Vec<String> = q
        .codes
        .split(',')
        .map(|c| c.trim().to_uppercase())
        .filter(|c| c.len() == 6 && c.chars().all(|ch| ch.is_ascii_digit()))
        .collect();

    // A bare 6-digit code is ambiguous for indices (000001 is both
    // 上证指数 and 平安银行), so the user's own watchlist — which stores
    // the resolved symbol — is the source of truth.
    let resolved = resolve_symbols(&state, user_id, &codes).await;

    // Running volume per symbol from the in-memory quote cache — lets the
    // volume ratio reflect today's partial session.
    let mut live_volumes: HashMap<String, i64> = HashMap::new();
    for (_, symbol) in &resolved {
        if let Some(entry) = state.quotes.get(symbol.as_str()) {
            live_volumes.insert(symbol.clone(), entry.value().volume);
        }
    }

    let elapsed = daily_metrics::elapsed_trading_minutes(
        chrono::Utc::now().with_timezone(&crate::models::market::CST),
    );

    let symbols: Vec<String> = resolved.iter().map(|(_, s)| s.clone()).collect();
    let mut redis = state.redis.clone();
    let by_symbol = daily_metrics::load_many(
        &state.data_sources,
        redis.as_mut(),
        &symbols,
        &live_volumes,
        elapsed,
    )
    .await;

    // Re-key the result by the code the caller sent.
    let mut out: HashMap<String, DailyMetrics> = HashMap::with_capacity(by_symbol.len());
    for (code, symbol) in &resolved {
        if let Some(m) = by_symbol.get(symbol) {
            out.insert(code.clone(), m.clone());
        }
    }

    Ok(Json(out))
}

/// Map every code to its exchange-prefixed symbol.
///
/// Codes present in the user's watchlist use the stored symbol; the rest
/// fall back to the exchange inferred from the ticker.
async fn resolve_symbols(
    state: &AppState,
    user_id: Uuid,
    codes: &[String],
) -> Vec<(String, String)> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT code, symbol FROM watchlist WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

    let known: HashMap<&str, &str> = rows
        .iter()
        .map(|(code, symbol)| (code.as_str(), symbol.as_str()))
        .collect();

    codes
        .iter()
        .map(|code| {
            let symbol = match known.get(code.as_str()) {
                Some(symbol) => (*symbol).to_string(),
                None => crate::adapters::tickflow::to_project_symbol(code),
            };
            (code.clone(), symbol)
        })
        .collect()
}

/// `GET /api/v1/watchlist` (simple list — without quotes)
async fn list(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let resp = svc.list_all(user_id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist`
async fn add(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateWatchlistInput>,
) -> AppResult<(StatusCode, Json<WatchlistItem>)> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let item = svc.add(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(item)))
}

/// `POST /api/v1/watchlist/batch`
async fn batch_add(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<BatchCreateWatchlistInput>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.add_batch(user_id, input).await?;
    Ok(Json(resp))
}

/// `PATCH /api/v1/watchlist/{id}`
async fn patch(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchWatchlistInput>,
) -> AppResult<Json<WatchlistItem>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let item = svc.patch(user_id, id, input).await?;
    Ok(Json(item))
}

/// `DELETE /api/v1/watchlist/{id}`
async fn remove(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.remove(user_id, id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist/{code}/top`
async fn move_to_top(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(code): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.move_to_top(user_id, &code).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/watchlist` (clear all)
async fn clear_all(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.clear_all(user_id).await?;
    Ok(Json(resp))
}

// ─── groups ─────────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/groups`
async fn list_groups(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<Vec<WatchlistGroup>>> {
    let user_id = parse_user_id(&ctx)?;
    let svc = make_service_mut(&state);
    let groups = svc.list_groups_with_counts(user_id).await?;
    Ok(Json(groups))
}

/// `POST /api/v1/watchlist/groups`
async fn create_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<CreateGroupInput>,
) -> AppResult<(StatusCode, Json<WatchlistGroup>)> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    let group = svc.create_group(user_id, input).await?;
    Ok((StatusCode::CREATED, Json(group)))
}

/// `PUT /api/v1/watchlist/groups/{id}`
async fn patch_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PatchGroupInput>,
) -> AppResult<Json<WatchlistGroup>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let group = svc.patch_group(user_id, id, input).await?;
    Ok(Json(group))
}

/// `DELETE /api/v1/watchlist/groups/{id}`
async fn delete_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.delete_group(user_id, id).await?;
    Ok(Json(resp))
}

/// `PUT /api/v1/watchlist/groups/reorder`
async fn reorder_groups(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<ReorderGroupsInput>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_user_id(&ctx)?;
    let mut svc = make_service_mut(&state);
    svc.reorder_groups(user_id, input).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// `POST /api/v1/watchlist/groups/{id}/clear`
async fn clear_group(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let id = parse_uuid(&id)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.clear_group(user_id, id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/watchlist/groups/{gid}/members/{sym}`
async fn add_member(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path((gid, sym)): Path<(String, String)>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let gid = parse_uuid(&gid)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.add_to_group(user_id, gid, &sym).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/watchlist/groups/{gid}/members/{sym}`
async fn remove_member(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path((gid, sym)): Path<(String, String)>,
) -> AppResult<Json<WatchlistListResponse>> {
    let user_id = parse_user_id(&ctx)?;
    let gid = parse_uuid(&gid)?;
    let mut svc = make_service_mut(&state);
    let resp = svc.remove_from_group(user_id, gid, &sym).await?;
    Ok(Json(resp))
}

// ─── imports ──────────────────────────────────────────────────────

/// `GET /api/v1/watchlist/ocr-status`
async fn ocr_status(
    State(state): State<AppState>,
    _ctx: axum::extract::Extension<UserContext>,
) -> AppResult<Json<OcrStatus>> {
    let status = state.watchlist_import.ocr_status().await;
    Ok(Json(status))
}

/// `POST /api/v1/watchlist/import-codes` body
#[derive(Debug, Deserialize)]
struct ImportCodesBody {
    text: String,
}

/// `POST /api/v1/watchlist/import-codes`
async fn import_codes(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(body): Json<ImportCodesBody>,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let result = state
        .watchlist_import
        .import_codes(user_id, &body.text)
        .await?;
    Ok(Json(result))
}

/// `POST /api/v1/watchlist/import-csv` multipart ≤5MB
async fn import_csv(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    mut multipart: Multipart,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let mut bytes = Bytes::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_e| AppError::ValidationRequired)?
    {
        if field.name() == Some("file") {
            bytes = field
                .bytes()
                .await
                .map_err(|e| AppError::Internal(format!("import-csv read field: {e}")))?;
            break;
        }
    }
    if bytes.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    let result = state.watchlist_import.import_csv(user_id, bytes).await?;
    Ok(Json(result))
}

/// `POST /api/v1/watchlist/import-image` multipart, up to 10 images
async fn import_image(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    mut multipart: Multipart,
) -> AppResult<Json<ImportResult>> {
    let user_id = parse_user_id(&ctx)?;
    let mut images = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_e| AppError::ImportTooManyImages)?
    {
        if field.name() == Some("image") {
            let bytes = field
                .bytes()
                .await
                .map_err(|e| AppError::Internal(format!("import-image read field: {e}")))?;
            images.push(bytes);
            if images.len() > 10 {
                return Err(AppError::ImportTooManyImages);
            }
        }
    }
    let result = state.watchlist_import.import_image(user_id, images).await?;
    Ok(Json(result))
}

// ─── router ─────────────────────────────────────────────────────────

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        // list / enriched
        .route("/", get(list))
        .route("/enriched", get(enriched))
        .route("/group-stats", get(group_stats))
        .route("/metrics", get(metrics))
        // single stock
        .route("/", post(add).delete(clear_all))
        .route("/batch", post(batch_add))
        .route("/:id", axum::routing::patch(patch).delete(remove))
        .route("/:code/top", post(move_to_top))
        // groups
        .route("/groups", get(list_groups).post(create_group))
        .route("/groups/reorder", put(reorder_groups))
        .route(
            "/groups/:id",
            axum::routing::patch(patch_group)
                .delete(delete_group)
                .put(patch_group),
        )
        .route("/groups/:id/clear", post(clear_group))
        .route(
            "/groups/:gid/members/:sym",
            post(add_member).delete(remove_member),
        )
        // imports — multipart caps: image 50MB / file 5MB
        .route(
            "/import-image",
            post(import_image).layer(DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route(
            "/import-csv",
            post(import_csv).layer(DefaultBodyLimit::max(5 * 1024 * 1024)),
        )
        .route("/import-codes", post(import_codes))
        .route("/ocr-status", get(ocr_status))
        // Unmatched watchlist paths answer 501 `not_implemented` rather
        // than a bare 404. `fallback` is used instead of a `/*path`
        // catch-all route because matchit cannot host a catch-all
        // alongside a parameterised route at the same level.
        .fallback(stub)
        .with_state(state)
}

async fn stub() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "code": "not_implemented",
            "message": "watchlist API endpoint not implemented",
        })),
    )
}
