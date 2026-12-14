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
use serde_json::{json, Value};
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
        // ★ 静态段优先于 ~:id~ —— 它放在参数路由之前，免得被当成策略 id。
        .route("/policy", get(policy_handler))
        .route("/data/sync", post(data_sync_handler))
        .route(
            "/:id",
            get(detail_handler)
                .put(update_handler)
                .delete(delete_handler),
        )
        // ★ 静态段：/from-factor 不能被 /:id 吃掉（方案 §11.3）。
        .route("/from-factor", post(from_factor_handler))
        .route("/:id/code", get(code_handler))
        .route("/validate", post(validate_handler))
        .route("/code/save", post(save_code_handler))
        .route("/dry-run", post(dry_run_handler))
        .route("/ai/generate", post(ai_generate_handler))
        .route("/:id/publish", post(publish_handler))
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
    let (strategies, errors) = pool::to_registered(rows, &state.strategy_dir);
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
    let (items, load_errors) =
        pool::build_list(&state.db, &file_registry, user_id, &state.strategy_dir).await?;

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
    let (items, _) =
        pool::build_list(&state.db, &file_registry, user_id, &state.strategy_dir).await?;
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
    // The carrier path is read **before** the delete -- the row is gone
    // afterwards, and a .py strategy without its file would still be
    // registered (the file registry is the source of truth).
    let carrier = pool::code_path_of(&state.db, user_id, &id).await?;
    if pool::delete(&state.db, user_id, &id).await? {
        let mut warnings = Vec::new();
        if let Some(path) = carrier {
            if !path.is_empty() {
                let root = state
                    .strategy_dir
                    .canonicalize()
                    .unwrap_or_else(|_| state.strategy_dir.clone());
                let file = std::path::Path::new(&path);
                let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
                if file.starts_with(&root) {
                    if let Err(error) = std::fs::remove_file(&file) {
                        warnings.push(format!("删除载体文件失败: {error}"));
                    }
                } else {
                    warnings.push("载体路径越界，未删除".to_string());
                }
            }
        }
        return Ok(Json(
            serde_json::json!({ "deleted": id, "warnings": warnings }),
        ));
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
    let outcome = engine::run(
        &state.db,
        &registry,
        state.strategy_runtime.as_ref(),
        user_id,
        &req,
    )
    .await?;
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
        state.strategy_runtime.as_ref(),
        user_id,
        input.asset_type.as_deref(),
        input.timeframe.as_deref(),
        input.as_of.as_deref(),
        // 策略池弹窗里勾选的策略（None = 全部匹配的）。
        input.strategy_ids.as_deref(),
    )
    .await?;
    Ok(Json(RunAllResponse {
        as_of: outcome.as_of,
        results: outcome.results,
        errors: outcome.errors,
    }))
}

/// The query of the merged cached view.
///
/// ★ 合并视图的口径是**一天 + 一个范围**：
///   - `date` = 哪一天（不给 = 本地缓存里最新的一天）；
///   - `strategy_ids` = 哪些策略（不给 = 那天全部；给了 = 只有这些）。
///   混进别的日期 = 「价格是这天的、指标是那天的」，页面上看不出来。
#[derive(Deserialize)]
struct CachedQuery {
    date: Option<String>,
    strategy_ids: Option<String>,
}

fn split_ids(raw: Option<&str>) -> Vec<String> {
    raw.map(|s| {
        s.split(',')
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

// GET /api/v1/strategies/cached?date=&strategy_ids=
async fn cached_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Query(q): Query<CachedQuery>,
) -> AppResult<Json<CachedResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let ids = split_ids(q.strategy_ids.as_deref());
    let narrow = if ids.is_empty() { None } else { Some(ids) };

    let as_of = match q.date.as_deref() {
        Some(raw) => engine::parse_as_of(raw)?,
        None => match cache::latest_trade_date(&state.db, user_id).await? {
            Some(date) => date,
            None => {
                return Ok(Json(CachedResponse {
                    as_of: None,
                    results: Default::default(),
                    updated_at: None,
                }))
            }
        },
    };

    let map = cache::load_day(&state.db, user_id, as_of, narrow.as_deref()).await?;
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
                    trade_date: Some(entry.trade_date),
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
    // ★ **每个策略自己的最新一次** —— 不是「所有策略里最新的一天」。
    //   后者会让「前几天跑过」的策略整张消失（卡片上写「待计算」，
    //   而它其实有结果）。
    let map = cache::load_latest_per_strategy(&state.db, user_id).await?;
    let as_of = map.values().map(|c| c.trade_date).max();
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
                    trade_date: Some(entry.trade_date),
                },
            )
        })
        .collect();
    Ok(Json(CachedResponse {
        as_of,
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
    // ★ 指标宽表(`daily_metrics`)是**派生**的 —— 只同步 bars 不同步 metrics,
    //   看板的**历史视图**(按日期取数)就还停在同步前的那一天:
    //   用户选昨天, 后端却只能给出前天的数据(或者干脆 409)。
    //   手动同步是用户主动点的, 必须把派生表一并刷新。
    let metrics = crate::jobs::daily_metrics::rebuild_daily_metrics(&state.db)
        .await
        .unwrap_or(0);
    Ok(Json(serde_json::json!({
        "instruments": summary.instruments,
        "profiles": summary.profiles,
        "bars": summary.bars,
        "boards": summary.boards,
        "daily_metrics_rows": metrics,
    })))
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
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::routing::any;
    use tower::ServiceExt;

    #[test]
    fn parse_uuid_rejects_garbage() {
        assert!(parse_uuid("nope").is_err());
    }

    /// The M6 endpoints (方案 §7.6 / §10.2) must resolve to their own
    /// routes — a two-segment path must not fall through to the
    /// single-segment `/:id` handler.
    #[tokio::test]
    async fn the_ai_and_publish_endpoints_resolve_to_their_own_routes() {
        let app = Router::new()
            .nest("/api/v1/strategies", router(AppState::dummy()))
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        for uri in [
            "/api/v1/strategies/ai/generate",
            "/api/v1/strategies/x/publish",
        ] {
            let status = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status();
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{uri}");
        }
    }
}

// ---------------------------------------------------------------------------
// The .py carrier (方案 §7.0 / §10.2)
// ---------------------------------------------------------------------------

/// GET /api/v1/strategies/{id}/code -- the carrier's source.
///
/// The editor reads the .py file through this endpoint; the sha256 lets
/// the client detect that the file changed under it.
async fn code_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let registry = merged_registry(&state, parse_uuid(&ctx.user_id)?).await?;
    let Some(strategy) = registry.get(&id) else {
        return Err(AppError::NotFoundStrategy);
    };
    let Some(path) = strategy.def.code_path.as_ref() else {
        return Err(AppError::ValidationStrategyCode(format!(
            "策略 {id} 没有 .py 载体"
        )));
    };
    let code = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| AppError::Internal(format!("读取策略源码失败: {e}")))?;
    Ok(Json(json!({
        "id": id,
        "code": code,
        "code_sha256": strategy.def.code_sha256,
        "execution_backend": strategy.def.execution_backend.as_str(),
        "required_features": strategy.def.required_features,
    })))
}

/// GET /api/v1/strategies/policy -- the contract the editor shows.
///
/// ★ **同一份白名单**：提示词里的白名单、闸门用的白名单、前端「契约
///   常量表」用的白名单 —— 三处必须是**同一份**（§7.6 / 方案 §11.1）。
///   两份清单漂移一次，人写出来的代码就会被闸门拒掉。
async fn policy_handler() -> AppResult<Json<Value>> {
    let policy = crate::services::strategy::loader::policy_summary();
    let constants: Vec<Value> = crate::services::strategy::loader::CONTRACT_CONSTANTS
        .iter()
        .map(|(name, meaning)| json!({ "name": name, "meaning": meaning }))
        .collect();
    // The columns the engine materialises for a strategy: the raw bar
    // columns plus every registered factor.
    let mut columns: Vec<String> = [
        "open",
        "high",
        "low",
        "close",
        "volume",
        "amount",
        "turnover_pct",
    ]
    .iter()
    .map(|c| c.to_string())
    .collect();
    columns.extend(
        crate::services::strategy::factors::known_ids()
            .into_iter()
            .map(|id| id.to_string()),
    );
    columns.sort();
    columns.dedup();
    Ok(Json(json!({
        "policy": policy,
        "constants": constants,
        "columns": columns,
        "entry_points": [
            crate::services::strategy::loader::ENTRY_FILTER,
            crate::services::strategy::loader::ENTRY_FILTER_EXIT,
            crate::services::strategy::loader::ENTRY_FILTER_HISTORY,
        ],
        "prefixed_columns": {
            "lag{n}_*": "第 n 根 bar 之前的值（引擎具名列，§7.2）",
            "q*_*": "按当日截面分位预计算的列",
        },
    })))
}

/// POST /api/v1/strategies/validate -- the static check.
///
/// The **first** of the two AST gates (§7.9.4): the Rust side reads the
/// module-level declaration, checks the backend / entry-point contract and
/// refuses the obvious escapes. The Python side runs the **second** gate
/// when the strategy is actually evaluated.
#[derive(Debug, Deserialize)]
pub struct ValidateCodeRequest {
    /// The .py source.
    pub code: String,
    /// The file name -- the strategy id must match it.
    #[serde(default)]
    pub filename: Option<String>,
}

async fn validate_handler(Json(req): Json<ValidateCodeRequest>) -> AppResult<Json<Value>> {
    let slug = req
        .filename
        .as_deref()
        .map(|name| {
            std::path::Path::new(name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| name.to_string())
        })
        .unwrap_or_default();

    let mut errors: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut meta = Value::Null;
    let mut deps: Vec<String> = Vec::new();
    let mut warmup_bars = 0usize;
    let mut execution_backend = String::new();

    match crate::services::strategy::loader::analyze(
        &req.code,
        &slug,
        crate::services::strategy::types::StrategySource::Custom,
    ) {
        Ok(analysis) => {
            let strategy = analysis.strategy;
            meta = serde_json::to_value(&strategy.def).unwrap_or(Value::Null);
            deps = strategy.required_features.iter().cloned().collect();
            execution_backend = strategy.backend.as_str().to_string();
            warmup_bars = strategy.def.lookback_days.unwrap_or(60);
            warnings = analysis.warnings;
        }
        Err(problems) => {
            for problem in problems {
                // ★ 错误带**行号**（方案 §11.3）：前端据此把用户带到出错的
                //   那一行 —— 没有行号的错误只能让人自己找。
                errors.push(json!({
                    "code": "E_STRATEGY",
                    "message": problem.message,
                    "line": problem.line,
                }));
            }
        }
    }

    Ok(Json(json!({
        "ok": errors.is_empty(),
        "meta": meta,
        "deps": deps,
        "required_features": deps,
        "execution_backend": execution_backend,
        "warmup_bars": warmup_bars,
        "errors": errors,
        "warnings": warnings,
    })))
}

/// POST /api/v1/strategies/from-factor -- generate a strategy from a factor.
///
/// 方案 §11.3「因子 → 策略」：一键产出**单因子排名**策略，存为草稿后
/// 可直接回测。
///
/// ★ **映射只有一处**（`services/strategy/generate.rs`）—— 方案里的
///   `entry_score / exit_score / top_rank` 是 TSP 的形状；本引擎的掩码
///   是布尔的，所以生成物里**没有**分数阈值，「取前 N」是**运行参数**。
///   响应里的 `mapping` 把这条差别写给前端看。
#[derive(Debug, Deserialize)]
struct FromFactorRequest {
    /// The factor to rank by.
    factor_id: String,
    /// `high` / `low` —— 因子方向未知时**必须**给。
    #[serde(default)]
    direction: Option<String>,
    /// 「取前 N」的默认值 —— 运行参数，不是载体的声明。
    #[serde(default)]
    top_rank: Option<usize>,
}

async fn from_factor_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<FromFactorRequest>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let factor_id = req.factor_id.trim().to_string();
    if factor_id.is_empty() {
        return Err(AppError::ValidationRequired);
    }

    // ① the factor's metadata (the builtin catalog, then the user's own).
    let meta =
        crate::services::strategy::generate::lookup_factor(&state.db, user_id, &factor_id).await?;

    // ② the direction —— the request wins, the factor's metadata is the
    //    fallback, and **unknown is refused** (a strategy that ranks by an
    //    unknown direction has no meaning).
    let direction = match req.direction.as_deref().map(str::trim) {
        Some("high") => Some(crate::services::strategy::types::ScoreDirection::High),
        Some("low") => Some(crate::services::strategy::types::ScoreDirection::Low),
        Some(other) if !other.is_empty() => {
            return Err(AppError::ValidationStrategyConfig(format!(
                "未知的因子方向: {other}(可用: high/low)"
            )))
        }
        _ => meta.direction,
    };
    let Some(direction) = direction else {
        return Err(AppError::ValidationStrategyConfig(format!(
            "因子 {factor_id} 的方向未知 —— 请指定方向（high/low）"
        )));
    };

    // ③ the strategy engine must be able to materialise it.
    if !crate::services::strategy::generate::engine_can_materialize(&factor_id) {
        return Err(AppError::ValidationStrategyConfig(format!(
            "因子 {factor_id} 不在策略引擎的可用列里 —— 生成出来的策略跑不起来"
        )));
    }

    // ④ generate + save (write / verify / roll back).
    let (outcome, slug) = crate::services::strategy::generate::generate_and_save(
        &state.db,
        &state.strategy_dir,
        user_id,
        &factor_id,
        &meta.label,
        direction,
    )
    .await?;

    // The registry is rebuilt so the new source is picked up immediately.
    let registry = crate::services::strategy::registry::Registry::load(&state.strategy_dir);
    *state.strategies.write().await = registry;

    let top_rank = req.top_rank.unwrap_or(20).clamp(1, 200);
    let direction_text = match direction {
        crate::services::strategy::types::ScoreDirection::High => "high",
        crate::services::strategy::types::ScoreDirection::Low => "low",
    };
    Ok(Json(json!({
        "slug": slug,
        "code_path": outcome.code_path,
        "code_sha256": outcome.code_sha256,
        "execution_backend": outcome.execution_backend,
        "factor_id": factor_id,
        "label": meta.label,
        "direction": direction_text,
        "run_defaults": crate::services::strategy::generate::run_defaults(top_rank),
        "mapping": [
            "top_rank → 载体里的参数「取前几名」（默认 20）+ 回测的「最大持仓数」（默认 20）；两者一致时组合最干净",
            "entry_score / exit_score → 本引擎的掩码是布尔的，没有分数阈值闸；这里的闸是**名次**（截面前 N 名入场、跌出前 N 出场）",
        ],
        "warnings": outcome.warnings,
    })))
}

/// POST /api/v1/strategies/code/save -- write the carrier to disk.
///
/// The write / verify / roll back flow lives in
/// services/strategy/code.rs; this handler only validates the request and
/// serializes the answer.
async fn save_code_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<crate::services::strategy::code::SaveRequest>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let outcome =
        crate::services::strategy::code::save_code(&state.db, &state.strategy_dir, user_id, &req)
            .await?;

    // The registry is rebuilt so the new source is picked up immediately.
    let registry = crate::services::strategy::registry::Registry::load(&state.strategy_dir);
    *state.strategies.write().await = registry;

    Ok(Json(json!({
        "slug": outcome.slug,
        "code_path": outcome.code_path,
        "code_sha256": outcome.code_sha256,
        "execution_backend": outcome.execution_backend,
        "revision": outcome.revision,
        "warnings": outcome.warnings,
    })))
}

/// POST /api/v1/strategies/dry-run -- run the strategy once.
///
/// The **dynamic** check (方案 §7.6 的第 6 道闸): the source is executed on
/// a one-row panel, so runtime errors surface here instead of in the
/// screener.
async fn dry_run_handler(
    State(state): State<AppState>,
    Json(req): Json<DryRunRequest>,
) -> AppResult<Json<Value>> {
    let outcome = crate::services::strategy::code::dry_run(
        state.strategy_runtime.as_ref(),
        &req.code,
        req.params.unwrap_or_default(),
    )
    .await?;
    Ok(Json(serde_json::to_value(outcome).unwrap_or(Value::Null)))
}

/// The body of POST /api/v1/strategies/dry-run.
#[derive(Debug, Deserialize)]
pub struct DryRunRequest {
    /// The .py source.
    pub code: String,
    /// The parameters to run with.
    #[serde(default)]
    pub params: Option<crate::services::strategy::types::Params>,
}

// ---------------------------------------------------------------------------
// AI generation + publish (方案 §7.6 / §10.2)
// ---------------------------------------------------------------------------

/// POST /api/v1/strategies/ai/generate -- ask the model for a strategy.
///
/// The response is the **source**, not a saved file: the user reviews it
/// and saves it through the code/save endpoint — the model never writes to
/// disk on its own (the write / verify / roll back flow belongs to the
/// save endpoint, §7.6).
async fn ai_generate_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<crate::services::strategy::ai_gen::GenerateRequest>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let creds = crate::services::ai::load_ai_creds(&state, user_id).await?;
    let outcome =
        crate::services::strategy::ai_gen::generate(state.llm.as_ref(), &creds, &req).await?;
    Ok(Json(serde_json::to_value(outcome).unwrap_or(Value::Null)))
}

/// POST /api/v1/strategies/:id/publish -- the human review gate.
///
/// The only way a strategy goes live (§7.6). Three preconditions: AI
/// source + draft state, at least one successful run, and the sampling
/// consistency check.
async fn publish_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let registry = merged_registry(&state, user_id).await?;
    let outcome = crate::services::strategy::publish::publish(
        &state.db,
        &registry,
        state.strategy_runtime.as_ref(),
        user_id,
        &id,
    )
    .await?;

    // The registry is rebuilt so the published source is picked up.
    let rebuilt = crate::services::strategy::registry::Registry::load(&state.strategy_dir);
    *state.strategies.write().await = rebuilt;

    Ok(Json(serde_json::to_value(outcome).unwrap_or(Value::Null)))
}
