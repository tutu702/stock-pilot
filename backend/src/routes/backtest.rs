//! HTTP routes for backtest — Issue #16 (SPEC §4.8).
//!
//! Mounted at `/backtest` inside `routes::api_v1::protected`. All
//! endpoints require a valid access token; the JWT middleware injects a
//! [`UserContext`] via Extension.

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode, StatusCode as AxStatus},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::backtest::{
    BacktestEnvelope, BacktestListResponse, BacktestQueuedResponse, BacktestReportDto,
    BacktestTaskKind, CreateBacktestRequest, OptimizeEnvelope, OptimizeQueuedResponse,
    OptimizeRequest, WalkForwardRequest,
};
use crate::services::backtest as svc;
use crate::services::backtest::task::RunDeps;
use crate::state::AppState;

pub fn router(state: AppState) -> axum::Router<AppState> {
    // ★ 路径是**相对**的 —— 这个路由在 `api_v1` 里被 `nest("/backtest")`
    //   挂载。写绝对路径会变成 `/api/v1/backtest/backtest/...` → 前端 404。
    Router::new()
        .route("/", post(create_handler).get(list_handler))
        .route("/strategies", get(strategies_handler))
        // ── M7：参数优化与样本外验证（方案 §8.10）──
        // ★ 静态段「optimize」/「walk-forward」优先于「:id」—— matchit
        //   按「静态 > 动态」匹配，所以这两组路径**不会**被 /:id 吃掉。
        .route("/optimize", post(optimize_handler))
        .route("/optimize/:id", get(optimize_result_handler))
        .route("/optimize/:id/export.csv", get(optimize_export_handler))
        .route("/walk-forward", post(walk_forward_handler))
        .route("/walk-forward/:id", get(walk_forward_result_handler))
        .route(
            "/walk-forward/:id/export.csv",
            get(walk_forward_export_handler),
        )
        .route("/:id", get(get_handler).delete(delete_handler))
        // ★ 取消（方案 §8.6 第 1 条）—— 静态段在参数路由旁边，matchit
        //   按「静态 > 动态」匹配，两条路径互不吃掉。
        .route("/:id/cancel", post(cancel_handler))
        .route("/:id/report", get(report_handler))
        .route("/:id/export.pdf", get(export_pdf_handler))
        .with_state(state)
}

// ── Handlers ──────────────────────────────────────────────────────────

async fn create_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<CreateBacktestRequest>,
) -> AppResult<(StatusCode, Json<BacktestQueuedResponse>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let deps = deps_for(&state);
    let resp = svc::create_task(
        &state.db,
        &deps,
        &state.backtest_orchestration,
        user_id,
        req,
    )
    .await?;
    // 201 Created — the endpoint creates a task resource. The task itself
    // runs asynchronously; the body carries its id and the queued status.
    Ok((StatusCode::CREATED, Json(resp)))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    page_size: Option<u32>,
}

/// The strategies the backtest form can pick from.
///
/// ★ 文件策略与 DB 策略**都**能回测（方案 §8.9 的「修复 ③」）：文件
///   注册表里的 builtin 策略在 `strategy` 表里没有行，光查那张表就选
///   不到它们。每项带一个 `ref` —— `{kind: "file"| "db", id}`。
async fn strategies_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
) -> AppResult<Json<serde_json::Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let rows: Vec<(Uuid, String, String, serde_json::Value, Option<String>)> = sqlx::query_as(
        "SELECT id, name, type, params_schema, code_path FROM strategy
         WHERE owner_id IS NULL OR owner_id = $1 OR is_public = TRUE
         ORDER BY name",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy list: {e}")))?;

    // The carriers the DB rows point at — a file listed here is **not**
    // listed a second time from the registry (§7.0: the file is the
    // source of truth, the row only points at it).
    let carriers: Vec<String> = rows
        .iter()
        .filter_map(|(_, _, _, _, path)| {
            path.as_deref()
                .filter(|p| !p.is_empty())
                .map(|p| p.to_string())
        })
        .collect();

    let mut items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(id, name, r#type, params_schema, _code_path)| {
            // A DB row is addressed by its uuid — the worker resolves it by
            // reading the carrier file directly, so it works even when the
            // file is not in the registry.
            serde_json::json!({
                "id": id,
                "name": name,
                "type": r#type,
                "params_schema": params_schema,
                "ref": { "kind": "db", "id": id },
            })
        })
        .collect();

    // The file registry — the builtin strategies that have no DB row.
    let registry = state.strategies.read().await;
    for registered in registry.list(None, None, true) {
        // ★ The id is the `.py` file's **META.id**, not its stem — the
        //   registry resolves the file to its declaration, and the two can
        //   differ.
        let id = registered.def.id.clone();
        let relative = registered
            .path
            .strip_prefix(&state.strategy_dir)
            .unwrap_or(&registered.path)
            .to_string_lossy()
            .to_string();
        if carriers.iter().any(|carrier| carrier == &relative) {
            continue;
        }
        items.push(serde_json::json!({
            "id": id,
            "name": registered.def.name,
            "type": "custom",
            "params_schema": registered.def.params,
            "ref": { "kind": "file", "id": id },
        }));
    }
    drop(registry);

    items.sort_by(|a, b| {
        a.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("name").and_then(|v| v.as_str()).unwrap_or(""))
    });
    Ok(Json(serde_json::json!({ "items": items })))
}

async fn list_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<BacktestListResponse>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let resp = svc::list_tasks(
        &state.db,
        user_id,
        q.page.unwrap_or(1),
        q.page_size.unwrap_or(20),
    )
    .await?;
    Ok(Json(resp))
}

async fn get_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<BacktestEnvelope>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let env = svc::get_task(&state.db, user_id, task_id).await?;
    Ok(Json(env))
}

async fn report_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<BacktestReportDto>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let r = svc::get_report(&state.db, user_id, task_id).await?;
    Ok(Json(r))
}

/// POST /api/v1/backtest/:id/cancel —— 取消一个进行中的回测。
async fn cancel_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let task = svc::cancel_task(&state.db, &state.backtest_orchestration, user_id, task_id).await?;
    Ok(Json(serde_json::to_value(task).unwrap_or(Value::Null)))
}

async fn delete_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<AxStatus> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    svc::delete_task(&state.db, user_id, task_id).await?;
    Ok(AxStatus::NO_CONTENT)
}

async fn export_pdf_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let bytes = svc::export_pdf(&state.db, user_id, task_id).await?;
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/pdf"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_static("attachment; filename=\"backtest.pdf\""),
    );
    Ok(resp)
}

// ── M7 handlers ────────────────────────────────────────────────────────

/// POST /backtest/optimize —— 参数优化（方案 §8.10）。
async fn optimize_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<OptimizeRequest>,
) -> AppResult<(StatusCode, Json<OptimizeQueuedResponse>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let deps = deps_for(&state);
    let resp = svc::create_optimize_task(
        &state.db,
        &deps,
        &state.backtest_orchestration,
        user_id,
        req,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

/// GET /backtest/optimize/:id —— 优化任务的状态 + 结果。
async fn optimize_result_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<OptimizeEnvelope>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let env = svc::get_optimization(
        &state.db,
        &state.optimize_store,
        user_id,
        task_id,
        BacktestTaskKind::Optimize,
    )
    .await?;
    Ok(Json(env))
}

/// GET /backtest/optimize/:id/export.csv —— 导出 CSV（§8.10）。
async fn optimize_export_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let csv =
        svc::export_optimization_csv(&state.db, &state.optimize_store, user_id, task_id).await?;
    Ok(csv_response(csv, "backtest-optimize.csv"))
}

/// POST /backtest/walk-forward —— 滚动样本外验证（方案 §8.10）。
async fn walk_forward_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(req): Json<WalkForwardRequest>,
) -> AppResult<(StatusCode, Json<OptimizeQueuedResponse>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let deps = deps_for(&state);
    let resp = svc::create_walk_forward_task(
        &state.db,
        &deps,
        &state.backtest_orchestration,
        user_id,
        req,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

/// GET /backtest/walk-forward/:id —— 滚动样本外任务的状态 + 结果。
async fn walk_forward_result_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<OptimizeEnvelope>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let env = svc::get_optimization(
        &state.db,
        &state.optimize_store,
        user_id,
        task_id,
        BacktestTaskKind::WalkForward,
    )
    .await?;
    Ok(Json(env))
}

/// GET /backtest/walk-forward/:id/export.csv —— 导出 CSV。
async fn walk_forward_export_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let task_id = parse_uuid(&id)?;
    let csv =
        svc::export_optimization_csv(&state.db, &state.optimize_store, user_id, task_id).await?;
    Ok(csv_response(csv, "backtest-walk-forward.csv"))
}

/// A CSV download response.
fn csv_response(csv: String, filename: &str) -> Response {
    let mut resp = Response::new(Body::from(csv));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    // ★ 文件名是**运行期**决定的 —— 用 from_str 而不是 from_static。
    let disposition = format!("attachment; filename=\"{filename}\"");
    if let Ok(value) = header::HeaderValue::from_str(&disposition) {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    resp
}

// ── Helpers ───────────────────────────────────────────────────────────

fn parse_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

/// The dependencies one backtest run needs.
///
/// ★ 引擎是**共享**的（`AppState.backtest_engine`）—— 它持有 sidecar 的
///   路径与超时，重建一次没有意义。并发闸（§11.1 Q1：单任务并发 ≤ 2）
///   在服务层，进程级共享。
fn deps_for(state: &AppState) -> RunDeps {
    RunDeps {
        engine: state.backtest_engine.clone(),
        runtime: state.strategy_runtime.clone(),
        strategies: state.strategies.clone(),
        strategy_root: state.config.strategy_dir.clone(),
        lookahead_audit: state.config.backtest_lookahead_audit,
        task_timeout: std::time::Duration::from_secs(state.config.backtest_task_timeout_secs),
        // ★ 资源闸的三条护栏（方案 §8.6 第 3 条）—— 配置是**唯一**来源。
        limits: crate::services::backtest::task::Limits {
            max_trading_days: state.config.backtest_max_trading_days,
            max_universe: state.config.backtest_max_universe,
            max_panel_rows: state.config.factor_panel_max_rows,
        },
        optimize_store: state.optimize_store.clone(),
    }
}
