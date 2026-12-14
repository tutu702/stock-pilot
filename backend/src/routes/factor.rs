//! 因子 HTTP 路由（方案 §10.1）。
//!
//! 端点（挂在 `/api/v1/factors`）：
//!   GET    /                → 因子目录（内置目录 + 当前用户的因子）
//!   GET    /:id             → 单个因子的 spec + 依赖链
//!   POST   /validate        → 表达式**编译期**校验（不执行）
//!   POST   /                → 新建用户因子（落 `draft`）
//!   PATCH  /:id             → 更新用户因子（公式变更 → 版本 +1 且回落 `draft`）
//!   POST   /:id/status      → 状态流转（`draft → active` 有前置校验）
//!   DELETE /:id             → 删除（被引用 → 409 `factor.referenced`）
//!   POST   /:id/archive     → 归档
//!   POST   /:id/unarchive   → 取消归档
//!
//! ★ `/trial`、`/report`、`/batch-report`、`/tasks/{id}`、`/:id/reports` 属于 **M6**，
//!   本轮已实现（方案 §6.6 / §10.1）：检验统计内核在
//!   `services/factor/validate.rs` + `services/factor/stats.rs`，
//!   异步任务队列在 `services/factor/task.rs`。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::factor::{FactorDefInput, FactorStatusInput};
use crate::repositories;
use crate::services::expr;
use crate::services::factor::validate;
use crate::services::factor::{
    self, registry, report as factor_report, store, task as factor_task,
};
use crate::state::AppState;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_handler).post(create_handler))
        .route("/validate", post(validate_handler))
        .route(
            "/:id",
            get(detail_handler)
                .patch(update_handler)
                .delete(delete_handler),
        )
        .route("/:id/status", post(status_handler))
        .route("/:id/archive", post(archive_handler))
        .route("/:id/unarchive", post(unarchive_handler))
        // --- M6：因子有效性检验（方案 §6.6 / §10.1）---
        .route("/trial", post(trial_handler))
        .route("/report", post(report_handler))
        .route("/batch-report", post(batch_report_handler))
        .route("/tasks/:task_id", get(task_status_handler))
        .route("/:id/reports", get(reports_handler))
        // --- 跨宿主一致性抽样校验（方案 §7.2 第五条）---
        .route("/consistency", post(consistency_handler))
        .with_state(state)
}

/// `POST /api/v1/factors/validate` 的请求体。
#[derive(Debug, Deserialize)]
pub struct ValidateRequest {
    /// 表达式文本（Polars 风味子集）。
    pub formula: String,
    /// 表达式语言 —— 目前只有 `polars`。
    #[serde(default)]
    pub lang: Option<String>,
}

/// 目录里的一行。
#[derive(Debug, Serialize)]
pub struct FactorEntry {
    pub id: String,
    pub label: String,
    pub group: String,
    pub group_label: String,
    pub kind: String,
    pub version: u32,
    pub direction: String,
    pub unit: String,
    pub warmup_bars: u16,
    pub pit: String,
    pub status: String,
    /// `builtin` —— M3 起用户因子是 `custom`。
    pub source: String,
    pub formula: Value,
    pub dependencies: Vec<String>,
    /// 支持的资产类别（`stock` / `etf` / `index`）。
    pub asset_types: Vec<String>,
    /// 是否已归档（仅用户因子；内置目录恒为 `false`）。
    pub archived: bool,
}

/// 一个展示分组及其因子数。
#[derive(Debug, Serialize)]
pub struct GroupEntry {
    pub key: String,
    pub label: String,
    pub count: usize,
}

/// `GET /api/v1/factors` 的筛选参数（全部可选）。
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    /// 资产类别（`stock` / `etf` / `index`）。
    #[serde(default)]
    pub asset_type: Option<String>,
    /// 分组 key。
    #[serde(default)]
    pub group: Option<String>,
    /// 状态（`draft` / `active` / `watch` / `retired`）。
    #[serde(default)]
    pub status: Option<String>,
    /// 关键字（匹配 id / label）。
    #[serde(default)]
    pub q: Option<String>,
    /// 是否把**已归档**的因子也列出来（因子库的「显示已归档」开关）。
    #[serde(default)]
    pub include_archived: Option<bool>,
}

/// `GET /api/v1/factors`
async fn list_handler(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
    user: Option<axum::extract::Extension<UserContext>>,
) -> AppResult<Json<Value>> {
    // 内置目录 + 当前用户的自定义因子（合并目录，用户因子排在后面）。
    let mut specs = registry::catalog();
    let mut user_ids: BTreeSet<String> = BTreeSet::new();
    let mut archived_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ctx) = &user {
        if let Ok(uid) = uuid::Uuid::parse_str(&ctx.user_id) {
            // 归档项默认不显示（方案 §11.3），但要能被翻出来取消归档。
            let want_archived = query.include_archived.unwrap_or(false);
            let listed = if want_archived {
                repositories::factor::list_including_archived(&state.db, uid).await
            } else {
                repositories::factor::list(&state.db, uid).await
            };
            if let Ok(defs) = listed {
                user_ids = defs.iter().map(|d| d.factor_id.clone()).collect();
                archived_ids = defs
                    .iter()
                    .filter(|d| d.archived_at.is_some())
                    .map(|d| d.factor_id.clone())
                    .collect();
                specs.extend(defs.iter().map(|d| store::user_def_to_spec(&d.to_def())));
            }
        }
    }

    let mut factors: Vec<FactorEntry> = Vec::with_capacity(specs.len());
    let mut groups: Vec<GroupEntry> = Vec::new();

    for spec in &specs {
        let group_key = spec.group.as_str();
        let group_label = spec.group.label();
        match groups.iter_mut().find(|g| g.key == group_key) {
            Some(g) => g.count += 1,
            None => groups.push(GroupEntry {
                key: group_key.to_string(),
                label: group_label.to_string(),
                count: 1,
            }),
        }
        let source = if user_ids.contains(&spec.id) {
            "custom"
        } else {
            "builtin"
        };
        factors.push(FactorEntry {
            id: spec.id.clone(),
            label: spec.label.clone(),
            group: group_key.to_string(),
            group_label: group_label.to_string(),
            kind: format!("{:?}", spec.kind).to_lowercase(),
            version: spec.version,
            direction: spec.direction.as_str().to_string(),
            unit: format!("{:?}", spec.unit).to_lowercase(),
            warmup_bars: spec.warmup_bars,
            pit: format!("{:?}", spec.pit).to_lowercase(),
            status: format!("{:?}", spec.status).to_lowercase(),
            source: source.to_string(),
            formula: serde_json::to_value(&spec.formula).unwrap_or(Value::Null),
            dependencies: spec.dependencies.iter().cloned().collect(),
            asset_types: spec
                .asset_types
                .iter()
                .map(|a| format!("{a:?}").to_lowercase())
                .collect(),
            archived: archived_ids.contains(&spec.id),
        });
    }

    // 筛选（参数都可选，空值 = 不筛）。`groups` 始终返回**未筛选**的全量，前端面板要靠它给分组计数。
    let filtered: Vec<FactorEntry> = factors
        .into_iter()
        .filter(|f| match &query.asset_type {
            Some(t) if !t.is_empty() => f.asset_types.iter().any(|a| a == t),
            _ => true,
        })
        .filter(|f| match &query.group {
            Some(g) if !g.is_empty() => &f.group == g,
            _ => true,
        })
        .filter(|f| match &query.status {
            Some(s) if !s.is_empty() => &f.status == s,
            _ => true,
        })
        .filter(|f| match &query.q {
            Some(q) if !q.trim().is_empty() => {
                let needle = q.trim().to_lowercase();
                f.id.to_lowercase().contains(&needle) || f.label.to_lowercase().contains(&needle)
            }
            _ => true,
        })
        .collect();

    // 数据代次 —— 前端据此判断缓存的因子值是否过期。
    let revision =
        repositories::dataset_revision::get(&state.db, repositories::dataset_revision::DAILY_BARS)
            .await
            .unwrap_or(1);

    Ok(Json(json!({
        "factors": filtered,
        "groups": groups,
        "revision": revision,
    })))
}

/// `GET /api/v1/factors/:id`
async fn detail_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    user: Option<axum::extract::Extension<UserContext>>,
) -> AppResult<Json<Value>> {
    // 内置目录优先；再找当前用户自己的因子。
    let spec = match registry::spec(&id) {
        Ok(spec) => spec,
        Err(crate::services::factor::FactorError::Unknown { .. }) => {
            let mut found = None;
            if let Some(ctx) = &user {
                if let Ok(uid) = uuid::Uuid::parse_str(&ctx.user_id) {
                    if let Ok(Some(row)) = repositories::factor::get(&state.db, uid, &id).await {
                        found = Some(store::user_def_to_spec(&row.to_def()));
                    }
                }
            }
            found.ok_or(AppError::NotFoundFactor)?
        }
        Err(other) => return Err(AppError::Internal(other.to_string())),
    };

    // 依赖链：直接依赖 + 传递依赖（按拓扑序）。
    // 内置因子用注册表的求值计划；用户因子用自己的依赖图。
    let mut chain: Vec<String> = Vec::new();
    if registry::spec(&spec.id).is_ok() {
        if let Ok(plan) = registry::plan(std::slice::from_ref(&spec.id)) {
            for id in plan.order {
                if id != spec.id && !chain.contains(&id) {
                    chain.push(id);
                }
            }
        }
    } else if let Some(ctx) = &user {
        if let Ok(uid) = uuid::Uuid::parse_str(&ctx.user_id) {
            chain = user_dependency_chain(&state.db, uid, &spec.id).await?;
        }
    }

    Ok(Json(json!({
        "factor": spec,
        "dependency_chain": chain,
    })))
}

/// 用户因子的依赖链（传递闭包，按发现顺序）。
///
/// 只能在用户自己的因子中解析；内置因子的依赖由注册表负责。
async fn user_dependency_chain(
    db: &sqlx::PgPool,
    user_id: uuid::Uuid,
    factor_id: &str,
) -> AppResult<Vec<String>> {
    let rows = repositories::factor::list(db, user_id).await?;
    let deps: BTreeMap<String, Vec<String>> = rows
        .iter()
        .map(|r| (r.factor_id.clone(), r.dependencies.clone()))
        .collect();
    let mut chain: Vec<String> = Vec::new();
    let mut queue: Vec<String> = deps.get(factor_id).cloned().unwrap_or_default();
    while let Some(id) = queue.pop() {
        if id == factor_id || chain.contains(&id) {
            continue;
        }
        chain.push(id.clone());
        if let Some(next) = deps.get(&id) {
            queue.extend(next.iter().cloned());
        }
    }
    Ok(chain)
}

/// `POST /api/v1/factors/validate` —— 编译期校验（**不执行**）。
///
/// 响应：`{ok, deps:[...], warmup_bars, errors:[{code,message,position,len}]}`。
/// `deps` 是表达式引用到的底层列与因子 id。
async fn validate_handler(Json(req): Json<ValidateRequest>) -> AppResult<Json<Value>> {
    if let Some(lang) = &req.lang {
        if lang != "polars" {
            return Err(AppError::ValidationExpression(format!(
                "暂不支持的表达式语言: {lang}(目前只有 polars)"
            )));
        }
    }

    // 参数占位符：校验阶段没有参数值 → 未解析的占位符报 E016。
    let substitution = expr::substitute_params(&req.formula, &Default::default());
    let mut errors: Vec<expr::ExprError> = substitution
        .unresolved
        .iter()
        .map(|(name, pos)| {
            expr::ExprError::with_message(
                expr::ExprErrorCode::UnresolvedParameter,
                format!("参数占位符未解析: {name}"),
                *pos,
                name.len(),
            )
        })
        .collect();

    let ctx = factor::compile_context(false);
    let outcome = expr::compile(&substitution.text, &ctx);
    errors.extend(outcome.errors.iter().cloned());

    let mut deps: Vec<String> = Vec::new();
    let mut warmup_bars = 0u16;
    if let Some(compiled) = &outcome.compiled {
        deps.extend(compiled.columns.iter().cloned());
        deps.extend(compiled.factors.iter().cloned());
        deps.sort();
        deps.dedup();
        warmup_bars = compiled.max_window.min(u16::MAX as usize) as u16;
    }

    Ok(Json(json!({
        "ok": errors.is_empty() && outcome.compiled.is_some(),
        "deps": deps,
        "warmup_bars": warmup_bars,
        "errors": errors,
    })))
}

// ============================================================================
// M6 — 因子有效性检验（方案 §6.6 / §10.1）
// ============================================================================

/// `POST /api/v1/factors/trial` 的请求体 —— 单因子快速试算（20..120 交易日）。
#[derive(Debug, Deserialize)]
pub struct TrialRequest {
    /// 因子 id（内置目录或用户因子）。
    pub factor_id: String,
    /// 交易日数（20..120）。
    #[serde(default = "default_trial_days")]
    pub days: u32,
    /// 资产类别。
    #[serde(default = "default_asset_type")]
    pub asset_type: String,
}

fn default_trial_days() -> u32 {
    60
}
fn default_asset_type() -> String {
    "stock".to_string()
}

/// `POST /api/v1/factors/report` 的请求体。
#[derive(Debug, Deserialize, Serialize)]
pub struct ReportRequestBody {
    /// 因子 id。
    pub factor_id: String,
    /// 区间起（缺省 = 最近 180 个交易日的起点）。
    #[serde(default)]
    pub start: Option<chrono::NaiveDate>,
    /// 区间止（缺省 = 最近一个交易日）。
    #[serde(default)]
    pub end: Option<chrono::NaiveDate>,
    /// 前向收益天数（1 / 3 / 5）。
    #[serde(default = "default_horizon")]
    pub horizon: u32,
    /// 调仓频率（daily / weekly / monthly）。
    #[serde(default = "default_rebalance")]
    pub rebalance: String,
    /// 分层数（2..=10）。
    #[serde(default = "default_n_groups")]
    pub n_groups: u8,
    /// 权重方式（equal / factor）。
    #[serde(default = "default_weighting")]
    pub weighting: String,
    /// 资产类别。
    #[serde(default = "default_asset_type")]
    pub asset_type: String,
    /// 标的池（缺省 = 全市场）。
    #[serde(default)]
    pub symbols: Option<Vec<String>>,
}

fn default_horizon() -> u32 {
    1
}
fn default_rebalance() -> String {
    "daily".to_string()
}
fn default_n_groups() -> u8 {
    5
}
fn default_weighting() -> String {
    "equal".to_string()
}

/// `POST /api/v1/factors/batch-report` 的请求体。
#[derive(Debug, Deserialize, Serialize)]
pub struct BatchReportRequestBody {
    /// 因子 id 列表（≤ 96）。
    pub factor_ids: Vec<String>,
    /// 标的池（≤ 1000）。
    #[serde(default)]
    pub symbols: Option<Vec<String>>,
    /// 交易日数（≤ 180）。
    #[serde(default = "default_batch_days")]
    pub days: usize,
    /// 前向收益天数（1 / 3 / 5）。
    #[serde(default = "default_horizon")]
    pub horizon: u32,
    /// 调仓频率（daily / weekly / monthly）。
    #[serde(default = "default_rebalance")]
    pub rebalance: String,
    /// 分层数（2..=10）。
    #[serde(default = "default_n_groups")]
    pub n_groups: u8,
    /// 权重方式（equal / factor）。
    #[serde(default = "default_weighting")]
    pub weighting: String,
    /// 资产类别。
    #[serde(default = "default_asset_type")]
    pub asset_type: String,
}

fn default_batch_days() -> usize {
    180
}

/// 把请求体翻译成服务层的请求（枚举解析失败 → 400）。
fn to_report_request(body: &ReportRequestBody) -> AppResult<factor_report::ReportRequest> {
    let rebalance = validate::Rebalance::parse(&body.rebalance).ok_or_else(|| {
        AppError::ValidationExpression(format!(
            "调仓频率不合法: {}（daily / weekly / monthly）",
            body.rebalance
        ))
    })?;
    let weighting = validate::GroupWeighting::parse(&body.weighting).ok_or_else(|| {
        AppError::ValidationExpression(format!(
            "权重方式不合法: {}（equal / factor）",
            body.weighting
        ))
    })?;
    Ok(factor_report::ReportRequest {
        factor_id: body.factor_id.clone(),
        start: body.start.unwrap_or_default(),
        end: body.end.unwrap_or_default(),
        horizon: body.horizon,
        rebalance,
        n_groups: body.n_groups,
        weighting,
        asset_type: body.asset_type.clone(),
        cost: validate::CostModel::default(),
        symbols: body.symbols.clone(),
    })
}

/// `POST /api/v1/factors/trial` —— 单因子快速试算（**同步**，方案 §10.1）。
///
/// 单因子 20-120 日的试算是轻量的，所以同步返回；
/// 但计算走 `spawn_blocking`，不占用 async 线程。
async fn trial_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(body): Json<TrialRequest>,
) -> AppResult<Json<Value>> {
    let user_id = parse_user_id(&ctx)?;
    if !(factor_report::MIN_TRIAL_DAYS as u32..=factor_report::MAX_TRIAL_DAYS as u32)
        .contains(&body.days)
    {
        return Err(AppError::ValidationOutOfRange);
    }

    // 区间 = 最近 `days` 个交易日。
    let dates = recent_trading_dates(&state.db, body.days as usize).await?;
    let Some(end) = dates.first().copied() else {
        return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
    };
    let Some(start) = dates.last().copied() else {
        return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
    };

    let req = factor_report::ReportRequest {
        factor_id: body.factor_id.clone(),
        start,
        end,
        horizon: 1,
        rebalance: validate::Rebalance::Daily,
        n_groups: 5,
        weighting: validate::GroupWeighting::Equal,
        asset_type: body.asset_type.clone(),
        cost: validate::CostModel::default(),
        symbols: None,
    };

    // 重活在 blocking 线程上跑。
    let db = state.db.clone();
    let redis = state.redis.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        futures::executor::block_on(factor_report::run_report(
            &db,
            user_id,
            &req,
            redis.as_ref(),
        ))
    })
    .await
    .map_err(|e| AppError::Internal(format!("trial task join: {e}")))??;

    let report = &outcome.report;
    Ok(Json(json!({
        "rank_ic": {
            "mean": report.ic.mean,
            "ir": report.ic.ir,
            "win_rate": report.ic.win_rate,
            "n_days": report.ic.n_days,
        },
        "t_nw": report.significance.t_nw,
        "t_naive": report.significance.t_naive,
        "p_value": report.significance.p_value,
        "q_value": report.significance.q_value,
        "nw_lag": report.significance.nw_lag,
        "verdict": report.verdict,
        "fingerprint": outcome.fingerprint,
        "report_id": outcome.id,
        "limitations": report.limitations,
    })))
}

/// `POST /api/v1/factors/report` —— 单因子检验（**异步**，立即返回 `{task_id}`）。
async fn report_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(body): Json<ReportRequestBody>,
) -> AppResult<Json<Value>> {
    let user_id = parse_user_id(&ctx)?;
    let mut req = to_report_request(&body)?;
    // 缺省的区间 = 最近 180 个交易日。
    if req.start == chrono::NaiveDate::default() || req.end == chrono::NaiveDate::default() {
        let dates = recent_trading_dates(&state.db, factor_report::MAX_BATCH_DAYS).await?;
        let Some(end) = dates.first().copied() else {
            return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
        };
        let Some(start) = dates.last().copied() else {
            return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
        };
        if req.end == chrono::NaiveDate::default() {
            req.end = end;
        }
        if req.start == chrono::NaiveDate::default() {
            req.start = start;
        }
    }

    let request_json = serde_json::to_value(&body).unwrap_or(Value::Null);
    let task_id = factor_task::create(
        &state.db,
        user_id,
        factor_task::TaskKind::FactorReport,
        &request_json,
    )
    .await?;

    // 后台跑 —— 请求立即返回。
    let db = state.db.clone();
    let redis = state.redis.clone();
    tokio::spawn(async move {
        let _ = factor_task::mark_running(&db, task_id).await;
        match factor_report::run_report(&db, user_id, &req, redis.as_ref()).await {
            Ok(outcome) => {
                let factor_id = outcome.report.factor_id.clone();
                let payload = json!({
                    "reports": [{
                        "report_id": outcome.id,
                        "factor_id": factor_id,
                        "fingerprint": outcome.fingerprint,
                        "payload": outcome.report,
                    }],
                    "q_values": { factor_id: outcome.report.significance.q_value },
                });
                let _ = factor_task::mark_success(&db, task_id, &payload).await;
            }
            Err(err) => {
                let _ = factor_task::mark_failed(&db, task_id, err.code(), &err.to_string()).await;
            }
        }
    });

    Ok(Json(json!({
        "task_id": task_id,
        "status": "queued",
    })))
}

/// `POST /api/v1/factors/batch-report` —— 批量检验（**异步**）。
///
/// q 值**批内统一**（方案 §6.6）：96 个因子一起挖，必然有一个「显著」，
/// 不做 FDR 校正等于自欺。
async fn batch_report_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Json(body): Json<BatchReportRequestBody>,
) -> AppResult<Json<Value>> {
    let user_id = parse_user_id(&ctx)?;
    let rebalance = validate::Rebalance::parse(&body.rebalance).ok_or_else(|| {
        AppError::ValidationExpression(format!(
            "调仓频率不合法: {}（daily / weekly / monthly）",
            body.rebalance
        ))
    })?;
    let weighting = validate::GroupWeighting::parse(&body.weighting).ok_or_else(|| {
        AppError::ValidationExpression(format!(
            "权重方式不合法: {}（equal / factor）",
            body.weighting
        ))
    })?;

    // 护栏在服务层再查一次（路由层不是唯一的入口）。
    if body.factor_ids.len() > factor_report::MAX_BATCH_FACTORS {
        return Err(AppError::ValidationTooLarge(format!(
            "批量检验最多 {} 个因子，收到 {} 个",
            factor_report::MAX_BATCH_FACTORS,
            body.factor_ids.len()
        )));
    }
    if let Some(symbols) = &body.symbols {
        if symbols.len() > factor_report::MAX_BATCH_SYMBOLS {
            return Err(AppError::ValidationTooLarge(format!(
                "批量检验最多 {} 个标的，收到 {} 个",
                factor_report::MAX_BATCH_SYMBOLS,
                symbols.len()
            )));
        }
    }
    if body.days > factor_report::MAX_BATCH_DAYS {
        return Err(AppError::ValidationTooLarge(format!(
            "批量检验最多 {} 个交易日，收到 {} 个",
            factor_report::MAX_BATCH_DAYS,
            body.days
        )));
    }

    let req = factor_report::BatchReportRequest {
        factor_ids: body.factor_ids.clone(),
        symbols: body.symbols.clone(),
        days: body.days,
        horizon: body.horizon,
        rebalance,
        n_groups: body.n_groups,
        weighting,
        asset_type: body.asset_type.clone(),
        cost: validate::CostModel::default(),
    };

    let request_json = serde_json::to_value(&body).unwrap_or(Value::Null);
    let task_id = factor_task::create(
        &state.db,
        user_id,
        factor_task::TaskKind::FactorBatchReport,
        &request_json,
    )
    .await?;

    let db = state.db.clone();
    let redis = state.redis.clone();
    tokio::spawn(async move {
        let _ = factor_task::mark_running(&db, task_id).await;
        match factor_report::run_batch_report(&db, user_id, &req, redis.as_ref()).await {
            Ok(outcome) => {
                let reports: Vec<Value> = outcome
                    .reports
                    .iter()
                    .map(|o| {
                        json!({
                            "report_id": o.id,
                            "factor_id": o.report.factor_id,
                            "fingerprint": o.fingerprint,
                            "payload": o.report,
                        })
                    })
                    .collect();
                let payload = json!({
                    "reports": reports,
                    "q_values": outcome.q_values,
                });
                let _ = factor_task::mark_success(&db, task_id, &payload).await;
            }
            Err(err) => {
                let _ = factor_task::mark_failed(&db, task_id, err.code(), &err.to_string()).await;
            }
        }
    });

    Ok(Json(json!({
        "task_id": task_id,
        "status": "queued",
    })))
}

/// `GET /api/v1/factors/tasks/{task_id}` —— 任务状态。
async fn task_status_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(task_id): Path<uuid::Uuid>,
) -> AppResult<Json<Value>> {
    let user_id = parse_user_id(&ctx)?;
    let row = factor_task::get(&state.db, user_id, task_id)
        .await?
        .ok_or(AppError::NotFoundTask)?;
    Ok(Json(json!({
        "task_id": row.id,
        "kind": row.kind,
        "status": factor_task::TaskStatus::parse(&row.status),
        "progress": row.progress,
        "request": row.request,
        "result": row.result,
        "error_code": row.error_code,
        "error": row.error,
        "created_at": row.created_at,
        "started_at": row.started_at,
        "finished_at": row.finished_at,
    })))
}

/// `GET /api/v1/factors/{id}/reports` —— 某个因子的历史检验报告。
async fn reports_handler(
    State(state): State<AppState>,
    axum::Extension(ctx): axum::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let user_id = parse_user_id(&ctx)?;
    let rows = repositories::factor::list_reports(&state.db, user_id, &id, 50).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "report_id": r.id,
                "factor_id": r.factor_id,
                "factor_version": r.factor_version,
                "asset_type": r.asset_type,
                "start_date": r.start_date,
                "end_date": r.end_date,
                "horizon": r.horizon,
                "rebalance": r.rebalance,
                "n_groups": r.n_groups,
                "weighting": r.weighting,
                "fingerprint": r.fingerprint,
                "limitations": r.limitations,
                "payload": r.payload,
                "created_at": r.created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// 从 JWT 上下文取用户 id。
fn parse_user_id(ctx: &UserContext) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(&ctx.user_id).map_err(|_| AppError::ForbiddenNotOwner)
}

/// `POST /api/v1/factors/consistency` —— 跨宿主一致性抽样校验。
///
/// ★ 这个端点**跑**比对，不是声明比对：Rust 侧用生产路径算一遍，
///   Python 侧用同一批输入重算一遍，逐元素比（容差 1e-9）。
///
/// ★ 运行时不可用 → 502 `upstream.strategy_runtime`（**不降级**）：
///   「跑不了」不能读成「跑过且通过」。发布闸门用的是同一个函数。
async fn consistency_handler(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let report = factor::consistency::run(state.strategy_runtime.as_ref()).await?;
    Ok(Json(serde_json::to_value(report).unwrap_or(Value::Null)))
}

/// 最近 N 个交易日（降序）。
async fn recent_trading_dates(db: &sqlx::PgPool, days: usize) -> AppResult<Vec<chrono::NaiveDate>> {
    let rows: Vec<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(days as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("recent trade dates: {e}")))?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::routing::any;
    use tower::ServiceExt;

    /// Every factor endpoint must resolve to a route.
    ///
    /// Each path is probed with a method the route does *not* accept: a
    /// matched path answers 405, an unmatched one falls through to the
    /// fallback stub (501). Neither reaches a handler, so no DB is needed.
    #[tokio::test]
    async fn every_factor_endpoint_resolves_to_a_route() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        let cases: &[(Method, &str)] = &[
            // / 只接 GET + POST —— PUT 探。
            (Method::PUT, "/api/v1/factors"),
            // /:id 只接 GET / PATCH / DELETE。
            (Method::POST, "/api/v1/factors/rsi14"),
            (Method::PUT, "/api/v1/factors/rsi14"),
            // /validate 只接 POST —— 用 GET 探。
            (Method::GET, "/api/v1/factors/validate"),
            // /:id/status 只接 POST。
            (Method::GET, "/api/v1/factors/rsi14/status"),
            // /:id/archive 只接 POST。
            (Method::DELETE, "/api/v1/factors/rsi14/archive"),
            // /:id/unarchive 只接 POST。
            (Method::GET, "/api/v1/factors/rsi14/unarchive"),
            // /consistency 只接 POST。
            (Method::GET, "/api/v1/factors/consistency"),
        ];
        for (method, uri) in cases {
            let status = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method.clone())
                        .uri(*uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status();
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {uri} did not resolve to a route (got {status})"
            );
        }
    }

    /// The M6 endpoints **are** mounted now (§6.6 / §10.1).
    ///
    /// 两段路径不能落到 `/:id`（单段）—— 它们各有自己的处理器。
    #[tokio::test]
    async fn the_m6_factor_endpoints_resolve_to_their_own_routes() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        // GET 只在这些路径上有处理器；用别的 method 探 —— 命中路由 → 405，
        // 没命中 → 落到 fallback 的 501。
        for uri in ["/api/v1/factors/tasks/abc", "/api/v1/factors/rsi14/reports"] {
            let status = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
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

    /// M6 的检验端点：方法约束（`/trial` 只接 POST ...）。
    #[tokio::test]
    async fn the_m6_inspection_endpoints_only_accept_post() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }))
            .with_state(AppState::dummy());
        for uri in [
            "/api/v1/factors/trial",
            "/api/v1/factors/report",
            "/api/v1/factors/batch-report",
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

    /// 目录端点返回内置因子 + 分组计数 + 数据代次。
    #[tokio::test]
    async fn the_catalog_endpoint_lists_the_builtin_factors() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .with_state(AppState::dummy());
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/factors")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let factors: Vec<Value> = serde_json::from_value(body["factors"].clone()).unwrap();
        assert!(!factors.is_empty(), "the builtin catalog must not be empty");
        assert!(factors.iter().all(|f| f["source"] == "builtin"));
        let groups: Vec<Value> = serde_json::from_value(body["groups"].clone()).unwrap();
        assert!(!groups.is_empty());
        // 分组计数应该等于因子总数。
        let total: usize = groups
            .iter()
            .map(|g| g["count"].as_u64().unwrap() as usize)
            .sum();
        assert_eq!(total, factors.len());
    }

    /// 筛选参数：`?group=` 与 `?q=`。
    #[tokio::test]
    async fn the_catalog_endpoint_filters_by_group_and_keyword() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .with_state(AppState::dummy());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/factors?group=momentum")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let factors: Vec<Value> = serde_json::from_value(body["factors"].clone()).unwrap();
        assert!(!factors.is_empty(), "the momentum group must not be empty");
        assert!(factors.iter().all(|f| f["group"] == "momentum"));

        // `?q=` 匹配 id / label（大小写不敏感）。
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/factors?q=RSI")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let factors: Vec<Value> = serde_json::from_value(body["factors"].clone()).unwrap();
        assert!(!factors.is_empty());
        assert!(factors.iter().all(|f| {
            let id = f["id"].as_str().unwrap().to_lowercase();
            let label = f["label"].as_str().unwrap().to_lowercase();
            id.contains("rsi") || label.contains("rsi")
        }));
    }

    /// 归档开关（§11.3）—— 内置因子恒不归档，字段必须在响应里。
    ///
    /// 归档项默认不显示，但要能被翻出来取消归档 —— 没有这个字段，
    /// 前端的「显示已归档」开关就是死的。
    #[tokio::test]
    async fn the_catalog_endpoint_always_reports_the_archived_flag() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .with_state(AppState::dummy());
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/factors")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let factors: Vec<Value> = serde_json::from_value(body["factors"].clone()).unwrap();
        assert!(!factors.is_empty());
        // 每个因子都带这个布尔字段，内置因子恒为 false。
        assert!(
            factors
                .iter()
                .all(|f| f["archived"].as_bool() == Some(false)),
            "every factor must carry the archived flag"
        );
    }

    /// 校验端点的行为 —— 编译期校验，不执行。
    #[tokio::test]
    async fn the_validate_endpoint_reports_dependencies_and_errors() {
        let app = Router::new()
            .nest("/api/v1/factors", router(AppState::dummy()))
            .with_state(AppState::dummy());

        // 合法的表达式。
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/factors/validate")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"formula":"rolling_mean(close, 20) + momentum20","lang":"polars"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["ok"], Value::Bool(true));
        let deps: Vec<String> = serde_json::from_value(body["deps"].clone()).unwrap();
        assert!(deps.contains(&"close".to_string()));
        assert!(deps.contains(&"momentum20".to_string()));
        assert_eq!(body["warmup_bars"], 20);

        // 非法表达式 → 结构化错误，不许 500。
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/factors/validate")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"formula":"no_such_fn(close)"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["ok"], Value::Bool(false));
        let errors: Vec<Value> = serde_json::from_value(body["errors"].clone()).unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["code"], "E002");
        assert!(errors[0]["position"].as_u64().is_some());
    }
}

// ---------------------------------------------------------------------------
// 用户因子 CRUD（§10.1）
// ---------------------------------------------------------------------------

/// `DELETE /api/v1/factors/{id}?force=false` 的查询参数。
#[derive(Debug, Default, Deserialize)]
pub struct DeleteQuery {
    /// 强删（跳过引用检查）。
    #[serde(default)]
    pub force: bool,
}

fn parse_uuid(s: &str) -> AppResult<uuid::Uuid> {
    uuid::Uuid::parse_str(s).map_err(|_| AppError::AuthTokenExpired)
}

/// `POST /api/v1/factors` —— 新建用户因子（落 `draft`）。
async fn create_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Json(input): Json<FactorDefInput>,
) -> AppResult<(axum::http::StatusCode, Json<Value>)> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let def = store::create(&state.db, user_id, &input).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        Json(serde_json::to_value(def).unwrap_or(Value::Null)),
    ))
}

/// `PATCH /api/v1/factors/{id}` —— 更新用户因子。
///
/// ★ **公式变更 → 版本 +1 且状态回落 `draft`**；只改元数据不动状态。
async fn update_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<FactorDefInput>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let def = store::update(&state.db, user_id, &id, &input).await?;
    Ok(Json(serde_json::to_value(def).unwrap_or(Value::Null)))
}

/// `POST /api/v1/factors/{id}/status` —— 状态流转。
async fn status_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Json(input): Json<FactorStatusInput>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let def = store::set_status(&state.db, user_id, &id, &input.status).await?;
    Ok(Json(serde_json::to_value(def).unwrap_or(Value::Null)))
}

/// `DELETE /api/v1/factors/{id}` —— 删除（被引用 → 409 `factor.referenced`）。
async fn delete_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> AppResult<axum::http::StatusCode> {
    let user_id = parse_uuid(&ctx.user_id)?;
    store::delete(&state.db, user_id, &id, query.force).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// `POST /api/v1/factors/{id}/archive` —— 归档。
async fn archive_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let def = store::set_archived(&state.db, user_id, &id, true).await?;
    Ok(Json(serde_json::to_value(def).unwrap_or(Value::Null)))
}

/// `POST /api/v1/factors/{id}/unarchive` —— 取消归档。
async fn unarchive_handler(
    State(state): State<AppState>,
    axum::extract::Extension(ctx): axum::extract::Extension<UserContext>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let user_id = parse_uuid(&ctx.user_id)?;
    let def = store::set_archived(&state.db, user_id, &id, false).await?;
    Ok(Json(serde_json::to_value(def).unwrap_or(Value::Null)))
}
