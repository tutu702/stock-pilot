//! Strategy HTTP routes.
//!
//! Endpoints (relative to the `/api/v1/strategies` mount):
//!   GET    /                    → the strategy pool
//!   POST   /                    → create a strategy
//!   GET    /:id                 → strategy detail (defaults + user overrides)
//!   PUT    /:id                 → update a strategy
//!   DELETE /:id                 → delete a strategy
//!   POST   /:id/star | /unstar  → star a strategy
//!   POST   /:id/duplicate       → copy a strategy
//!   POST   /run                 → run one strategy
//!   POST   /run_all             → run every applicable strategy
//!   GET    /cached              → cached results of the latest trading day
//!   GET    /cached-summary      → the same without the rows
//!   GET    /cached-result/:id   → cached rows of one strategy
//!   POST   /config              → save the user's overrides
//!   PATCH  /config              → update part of the user's overrides
//!   DELETE /config/:id          → drop the user's overrides
//!   POST   /reload              → rebuild the file registry
//!   POST   /data/sync           → refresh the local market data

use std::collections::HashSet;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid as UuidType;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::strategy::{
    CachedResponse, CachedResultResponse, CachedStrategyEntry, PoolStrategy, PoolStrategyInput,
    RunAllRequest, RunAllResponse, RunStrategyRequest, RunStrategyResponse, StarResponse,
    StrategyConfigRequest, StrategyConfigResponse, StrategyDetailResponse, StrategyListResponse,
};
use crate::services::strategy::cache;
use crate::services::strategy::engine::{self, RunRequest};
use crate::services::strategy::overrides;
use crate::services::strategy::pool;
use crate::services::strategy::registry::{self, Registry};
use crate::services::strategy::types::{BasicFilter, Params};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_handler).post(create_handler))
        .route("/run", post(run_handler))
        .route("/run_all", post(run_all_handler))
        .route("/cached", get(cached_handler))
        .route("/cached-summary", get(cached_summary_handler))
        .route("/cached-result/:id", get(cached_result_handler))
        .route("/config", post(config_handler).patch(config_patch_handler))
        .route("/config/:id", delete(config_delete_handler))
        .route("/reload", post(reload_handler))
        .route("/data/sync", post(data_sync_handler))
        .route(
            "/:id",
            get(detail_handler)
                .put(update_handler)
                .delete(delete_handler),
        )
        .route("/:id/star", post(star_handler))
        .route("/:id/unstar", post(unstar_handler))
        .route("/:id/duplicate", post(duplicate_handler))
        .with_state(state)
}

fn parse_uuid(s: &str) -> AppResult<UuidType> {
    UuidType::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

/// The file registry merged with the strategies the user owns.
async fn merged_registry(state: &AppState, user_id: UuidType) -> AppResult<Registry> {
    let mut registry = state.strategies.read().await.clone();
    let rows = pool::load_rows(&state.db, user_id).await?;
    let (strategies, errors) = pool::to_registered(rows);
    registry.load_errors.extend(errors);
    registry.extend(strategies);
    Ok(registry)
}

#[derive(Deserialize)]
struct ListQuery {
    asset_type: Option<String>,
    timeframe: Option<String>,
    #[serde(default)]
    include_research: bool,
}

// GET /api/v1/strategies?asset_type=&timeframe=
async fn list_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<StrategyListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let file_registry = state.strategies.read().await.clone();
    let (items, load_errors) = pool::build_list(&state.db, &file_registry, user_id).await?;

    let items = items
        .into_iter()
        .filter(|item| q.include_research || !item.research_only)
        .filter(|item| match &q.asset_type {
            Some(at) => item.asset_types.iter().any(|a| a == at),
            None => true,
        })
        .filter(|item| match &q.timeframe {
            Some(tf) => item.timeframes.iter().any(|t| t == tf),
            None => true,
        })
        .map(pool_item_to_wire)
        .collect();

    Ok(Json(StrategyListResponse { items, load_errors }))
}

fn pool_item_to_wire(item: pool::PoolItem) -> PoolStrategy {
    PoolStrategy {
        id: item.id,
        name: item.name,
        description: item.description,
        category: item.category.as_str().to_string(),
        category_label: item.category.label().to_string(),
        tags: item.tags,
        author: item.author,
        source: item.source.as_str().to_string(),
        is_public: item.is_public,
        can_edit: item.can_edit,
        star_count: item.star_count,
        starred: item.starred,
        last_run_at: item.last_run_at,
        updated_at: item.updated_at,
        asset_types: item.asset_types,
        timeframes: item.timeframes,
        research_only: item.research_only,
        params: item.params,
        scoring: item.scoring,
        scoring_directions: item.scoring_directions,
    }
}

// POST /api/v1/strategies — create a user strategy.
async fn create_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<PoolStrategyInput>,
) -> AppResult<(StatusCode, Json<PoolStrategy>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let file_registry = state.strategies.read().await.clone();
    let taken = taken_ids(&state.db, &file_registry).await?;
    let input = pool::PoolInput {
        name: input.name,
        description: input.description,
        category: input.category,
        tags: input.tags,
        is_public: input.is_public,
        document: input.document,
    };
    let (slug, row) = pool::create(&state.db, user_id, &input, &taken).await?;

    let mut item = pool_item_of_row(&row, user_id);
    item.id = slug;
    Ok((StatusCode::CREATED, Json(pool_item_to_wire(item))))
}

/// The ids that are already taken — the file registry plus the stored rows.
async fn taken_ids(db: &sqlx::PgPool, file_registry: &Registry) -> AppResult<HashSet<String>> {
    let mut taken: HashSet<String> = file_registry.strategies.keys().cloned().collect();
    let rows: Vec<(String,)> = sqlx::query_as("SELECT slug FROM strategy WHERE slug IS NOT NULL")
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("load slugs: {e}")))?;
    for (slug,) in rows {
        taken.insert(slug);
    }
    Ok(taken)
}

/// The pool rows of one strategy, shaped like a pool item.
fn pool_item_of_row(row: &pool::PoolRow, user_id: UuidType) -> pool::PoolItem {
    let def = pool::to_definition(row).ok();
    pool::PoolItem {
        id: row.strategy_id(),
        name: row.name.clone(),
        description: row.description.clone().unwrap_or_default(),
        category: crate::services::strategy::types::StrategyCategory::parse(&row.category),
        tags: row.tags.clone(),
        author: if row.author.is_empty() {
            "我".to_string()
        } else {
            row.author.clone()
        },
        source: crate::services::strategy::types::StrategySource::Custom,
        is_public: row.is_public,
        can_edit: row.owner_id == Some(user_id),
        star_count: 0,
        starred: false,
        last_run_at: None,
        updated_at: row.updated_at,
        asset_types: def
            .as_ref()
            .map(|d| d.asset_types.clone())
            .unwrap_or_default(),
        timeframes: def
            .as_ref()
            .map(|d| d.timeframes.clone())
            .unwrap_or_default(),
        research_only: def.as_ref().map(|d| d.research_only).unwrap_or(false),
        params: def.as_ref().map(|d| d.params.clone()).unwrap_or_default(),
        scoring: def.as_ref().map(|d| d.scoring.clone()).unwrap_or_default(),
        scoring_directions: def
            .as_ref()
            .map(|d| d.scoring_directions.clone())
            .unwrap_or_default(),
    }
}

// GET /api/v1/strategies/:id
async fn detail_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StrategyDetailResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let file_registry = state.strategies.read().await.clone();
    let (items, _) = pool::build_list(&state.db, &file_registry, user_id).await?;
    let item = items
        .into_iter()
        .find(|item| item.id == id)
        .ok_or(AppError::NotFoundStrategy)?;

    let registry = merged_registry(&state, user_id).await?;
    let registered = registry.get(&id).ok_or(AppError::NotFoundStrategy)?;
    let def = &registered.def;

    let stored = overrides::load(&state.db, user_id, &id).await?;
    let config = engine::resolve_config(def, &stored, None);
    let document = pool::document_of(def);

    Ok(Json(StrategyDetailResponse {
        strategy: pool_item_to_wire(item),
        params_defaults: config.params,
        basic_filter: config.basic_filter,
        stop_loss: stored.stop_loss.or(def.stop_loss),
        max_hold_days: stored.max_hold_days.or(def.max_hold_days),
        display_limit: stored.display_limit,
        entry: def.entry.clone(),
        exit: def.exit.clone(),
        document,
        composite_children: None,
    }))
}

// PUT /api/v1/strategies/:id — update a strategy the user owns.
async fn update_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<PoolStrategyInput>,
) -> AppResult<Json<PoolStrategy>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let input = pool::PoolInput {
        name: input.name,
        description: input.description,
        category: input.category,
        tags: input.tags,
        is_public: input.is_public,
        document: input.document,
    };
    let row = pool::update(&state.db, user_id, &id, &input).await?;
    Ok(Json(pool_item_to_wire(pool_item_of_row(&row, user_id))))
}

// DELETE /api/v1/strategies/:id
async fn delete_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;

    // A stored strategy goes first; the file-backed ones are handled below.
    if pool::delete(&state.db, user_id, &id).await? {
        return Ok(Json(serde_json::json!({ "deleted": id, "warnings": [] })));
    }

    let registry = state.strategies.read().await.clone();
    let registered = registry.get(&id).ok_or(AppError::NotFoundStrategy)?;

    if !registered.source.is_user_writable() {
        return Err(AppError::ForbiddenNotOwner);
    }

    // The file has to live inside the strategy directory — a crafted id
    // must never escape it.
    let root = state
        .strategy_dir
        .canonicalize()
        .unwrap_or_else(|_| state.strategy_dir.clone());
    let path = registered
        .path
        .canonicalize()
        .unwrap_or_else(|_| registered.path.clone());
    if !path.starts_with(&root) {
        return Err(AppError::ValidationRequired);
    }

    std::fs::remove_file(&path).map_err(|e| AppError::Internal(format!("delete strategy: {e}")))?;

    // Derived state is cleaned up best-effort — a failing cleanup must not
    // fail the delete itself.
    let mut warnings = Vec::new();
    if let Err(e) = overrides::delete_for_strategy(&state.db, &id).await {
        warnings.push(format!("清理用户覆盖失败: {e}"));
    }
    if let Err(e) = cache::clear_strategy(&state.db, user_id, &id).await {
        warnings.push(format!("清理结果缓存失败: {e}"));
    }

    // Rebuild the registry so the strategy disappears from the list.
    if let Ok(next) = Registry::reload(&state.strategy_dir) {
        *state.strategies.write().await = next;
    }

    Ok(Json(
        serde_json::json!({ "deleted": id, "warnings": warnings }),
    ))
}

// POST /api/v1/strategies/:id/star
async fn star_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StarResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    pool::set_star(&state.db, user_id, &id, true).await?;
    let counts = pool::star_counts(&state.db).await?;
    Ok(Json(StarResponse {
        star_count: counts.get(&id).copied().unwrap_or(0),
        starred: true,
        strategy_id: id,
    }))
}

// POST /api/v1/strategies/:id/unstar
async fn unstar_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<StarResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    pool::set_star(&state.db, user_id, &id, false).await?;
    let counts = pool::star_counts(&state.db).await?;
    Ok(Json(StarResponse {
        star_count: counts.get(&id).copied().unwrap_or(0),
        starred: false,
        strategy_id: id,
    }))
}

// POST /api/v1/strategies/:id/duplicate
async fn duplicate_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<(StatusCode, Json<PoolStrategy>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let file_registry = state.strategies.read().await.clone();
    let mut taken = taken_ids(&state.db, &file_registry).await?;

    // A file-backed strategy is copied by reading its document.
    let source = pool::load_rows(&state.db, user_id)
        .await?
        .into_iter()
        .find(|row| row.strategy_id() == id);
    let slug = match source {
        Some(_) => pool::duplicate(&state.db, user_id, &id, &taken).await?,
        None => {
            let registered = file_registry
                .strategies
                .get(&id)
                .ok_or(AppError::NotFoundStrategy)?;
            let def = registered.def.clone();
            let input = pool::PoolInput {
                name: format!("{} 副本", def.name),
                description: Some(def.description.clone()),
                category: Some(def.category.as_str().to_string()),
                tags: def.tags.clone(),
                is_public: Some(false),
                document: pool::document_of(&def),
            };
            let (slug, _) = pool::create(&state.db, user_id, &input, &taken).await?;
            slug
        }
    };
    taken.insert(slug.clone());

    let row = pool::load_rows(&state.db, user_id)
        .await?
        .into_iter()
        .find(|row| row.strategy_id() == slug)
        .ok_or(AppError::NotFoundStrategy)?;
    Ok((
        StatusCode::CREATED,
        Json(pool_item_to_wire(pool_item_of_row(&row, user_id))),
    ))
}

// POST /api/v1/strategies/run
async fn run_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<RunStrategyRequest>,
) -> AppResult<Json<RunStrategyResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let registry = merged_registry(&state, user_id).await?;
    let req = RunRequest {
        strategy_id: input.strategy_id,
        params: input.params,
        as_of: input.as_of,
        limit: input.limit,
        order_by: input.order_by,
        descending: input.descending,
    };
    let outcome = engine::run(&state.db, &registry, user_id, &req).await?;
    Ok(Json(RunStrategyResponse {
        strategy_id: outcome.strategy_id,
        as_of: outcome.as_of,
        rows: outcome.rows,
        total: outcome.total,
        weights: outcome.weights,
        elapsed_ms: outcome.elapsed_ms,
    }))
}

// POST /api/v1/strategies/run_all
async fn run_all_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<RunAllRequest>,
) -> AppResult<Json<RunAllResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let registry = merged_registry(&state, user_id).await?;
    if let Some(as_of) = input.as_of.as_deref() {
        engine::parse_as_of(as_of)?;
    }
    let outcome = engine::run_all(
        &state.db,
        &registry,
        user_id,
        input.asset_type.as_deref(),
        input.timeframe.as_deref(),
        input.as_of.as_deref(),
    )
    .await?;
    Ok(Json(RunAllResponse {
        as_of: outcome.as_of,
        results: outcome.results,
        errors: outcome.errors,
    }))
}

// GET /api/v1/strategies/cached
async fn cached_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<CachedResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let Some((as_of, map)) = cache::load_latest(&state.db, user_id).await? else {
        return Ok(Json(CachedResponse {
            as_of: None,
            results: Default::default(),
            updated_at: None,
        }));
    };
    let updated_at = map.values().map(|c| c.updated_at).max();
    let results = map
        .into_iter()
        .map(|(id, entry)| {
            (
                id,
                CachedStrategyEntry {
                    total: entry.total,
                    elapsed_ms: entry.elapsed_ms,
                    rows: serde_json::from_value(entry.rows).ok(),
                },
            )
        })
        .collect();
    Ok(Json(CachedResponse {
        as_of: Some(as_of),
        results,
        updated_at,
    }))
}

// GET /api/v1/strategies/cached-summary
async fn cached_summary_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<CachedResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let Some((as_of, map)) = cache::load_latest(&state.db, user_id).await? else {
        return Ok(Json(CachedResponse {
            as_of: None,
            results: Default::default(),
            updated_at: None,
        }));
    };
    let updated_at = map.values().map(|c| c.updated_at).max();
    let results = map
        .into_iter()
        .map(|(id, entry)| {
            (
                id,
                CachedStrategyEntry {
                    total: entry.total,
                    elapsed_ms: entry.elapsed_ms,
                    rows: None,
                },
            )
        })
        .collect();
    Ok(Json(CachedResponse {
        as_of: Some(as_of),
        results,
        updated_at,
    }))
}

// GET /api/v1/strategies/cached-result/:id
async fn cached_result_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<CachedResultResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let Some(entry) = cache::load_one(&state.db, user_id, &id).await? else {
        return Ok(Json(CachedResultResponse {
            strategy_id: id,
            as_of: None,
            total: 0,
            rows: Vec::new(),
            updated_at: None,
        }));
    };
    Ok(Json(CachedResultResponse {
        strategy_id: entry.strategy_id,
        as_of: Some(entry.trade_date),
        total: entry.total,
        rows: serde_json::from_value(entry.rows).unwrap_or_default(),
        updated_at: Some(entry.updated_at),
    }))
}

// POST /api/v1/strategies/config
async fn config_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<StrategyConfigRequest>,
) -> AppResult<Json<StrategyConfigResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let registry = merged_registry(&state, user_id).await?;
    let registered = registry
        .get(&input.strategy_id)
        .ok_or(AppError::NotFoundStrategy)?;
    overrides::validate(&input.payload).map_err(AppError::ValidationStrategyConfig)?;

    let mut payload = input.payload;
    strip_defaults(&mut payload, registered);

    overrides::save(&state.db, user_id, &registered.def.id, &payload).await?;
    Ok(Json(StrategyConfigResponse {
        strategy_id: registered.def.id.clone(),
        payload,
    }))
}

// PATCH /api/v1/strategies/config
async fn config_patch_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<StrategyConfigRequest>,
) -> AppResult<Json<StrategyConfigResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let registry = merged_registry(&state, user_id).await?;
    let registered = registry
        .get(&input.strategy_id)
        .ok_or(AppError::NotFoundStrategy)?;
    overrides::validate(&input.payload).map_err(AppError::ValidationStrategyConfig)?;

    let merged = overrides::patch(&state.db, user_id, &registered.def.id, &input.payload).await?;
    let mut payload = merged;
    strip_defaults(&mut payload, registered);
    overrides::save(&state.db, user_id, &registered.def.id, &payload).await?;

    Ok(Json(StrategyConfigResponse {
        strategy_id: registered.def.id.clone(),
        payload,
    }))
}

// DELETE /api/v1/strategies/config/:id
async fn config_delete_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    overrides::delete(&state.db, user_id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// POST /api/v1/strategies/reload
async fn reload_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    let _user = parse_uuid(&ctx.user_id)?;
    match Registry::reload(&state.strategy_dir) {
        Ok(next) => {
            let total = next.strategies.len();
            *state.strategies.write().await = next;
            // The strategies may have changed — the cached results no
            // longer describe them.
            if let Err(e) = cache::clear_global(&state.db).await {
                tracing::warn!(err = %e, "clearing the strategy cache failed");
            }
            Ok(Json(serde_json::json!({ "total": total })))
        }
        Err(errors) => {
            let detail = errors
                .iter()
                .map(|e| format!("{}: {}", e.file, e.error))
                .collect::<Vec<_>>()
                .join("；");
            Err(AppError::StrategyLoadFailed(format!(
                "策略加载失败，已保留上一版注册表。{detail}"
            )))
        }
    }
}

// POST /api/v1/strategies/data/sync
async fn data_sync_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    let _user = parse_uuid(&ctx.user_id)?;
    let summary =
        crate::jobs::daily_sync::sync_once(&state.db, state.data_sources.as_ref()).await?;
    Ok(Json(serde_json::to_value(summary).unwrap_or_default()))
}

/// Drop the parts of an override that are identical to the strategy's own
/// defaults so the stored document only carries real adjustments.
fn strip_defaults(
    payload: &mut overrides::OverridePayload,
    registered: &registry::RegisteredStrategy,
) {
    let def = &registered.def;
    let defaults: Params = def.default_params();
    let default_filter = BasicFilter::engine_defaults().merge(&def.basic_filter);
    payload.strip_defaults(&defaults, &default_filter, &def.scoring);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uuid_rejects_garbage() {
        assert!(parse_uuid("nope").is_err());
    }
}
