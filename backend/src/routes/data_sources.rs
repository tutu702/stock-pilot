//! 数据源管理路由 —— `/api/v1/data-sources/*`。
//!
//! 设置页「数据源」tab 的后端。全部端点挂在 `protected` 作用域
//! (JWT 校验 + 60 次/分钟/用户 限流), 不新增公开端点。
//!
//! 契约(技术方案 §8):
//!
//! | 方法 | 路径 | 说明 |
//! | :--- | :--- | :--- |
//! | GET | `/data-sources` | 源卡片列表 + 加载错误 |
//! | GET | `/data-sources/capability-matrix` | 能力矩阵 |
//! | PUT | `/data-sources/routes` | 整表写路由偏好 |
//! | POST | `/data-sources/:name/key` | 先探后存 |
//! | DELETE | `/data-sources/:name/key` | 清除界面凭据 |
//! | POST | `/data-sources/:name/test` | 试拉(不写任何数据) |
//! | POST | `/data-sources/reload` | 重新加载内置源与路由 |
//!
//! 三条硬约定:
//!
//! * **完整 Key 永不出后端** —— 只回 `api_key_masked`。
//! * 路由表里出现未注册的源名 → **不报错**, 按「回退默认源」处理并回显回退值。
//! * 路由表里出现未知的能力 id → `400 validation.required`(拼写错误必须让用户看见)。
//!
//! **路由键 = 能力 id**(`daily` / `adj_factor` / `realtime` / `minute` /
//! `depth5` / `financial` / `full_minute`) —— 与能力矩阵的 `id`、
//! `data_source_route` 表主键同一处键空间。`PUT /routes` 的 body 键、
//! 矩阵的 `id`、表的主键三处同名同值。

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapters::provider::{Dataset, MarketSource};
use crate::error::{AppError, AppResult};
use crate::services::data_source::{CapabilityMatrix, ProviderInfo};
use crate::state::AppState;

/// 试拉时默认使用的标的 —— 用户没给 codes 时的兜底。
const DEFAULT_PROBE_CODE: &str = "600519";

/// 试拉返回的预览行数。
const PREVIEW_ROWS: usize = 5;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_sources))
        .route("/capability-matrix", get(capability_matrix))
        .route("/routes", put(set_routes))
        .route("/:name/key", post(save_key).delete(clear_key))
        .route("/:name/test", post(test_source))
        .route("/reload", post(reload))
        .with_state(state)
}

/// `GET /api/v1/data-sources` → `{ providers, errors }`
async fn list_sources(State(state): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    Ok(Json(sources_payload(&state).await))
}

/// `GET /api/v1/data-sources/capability-matrix`
async fn capability_matrix(State(state): State<AppState>) -> AppResult<Json<CapabilityMatrix>> {
    Ok(Json(state.data_sources.capability_matrix().await))
}

/// `PUT /api/v1/data-sources/routes`
///
/// body 的键 = 能力 id, 值 = 源名。整表覆盖(前端一次发全量)。
/// 响应回显**生效值** —— 键仍是能力 id(与 body 同一套键空间),
/// 未注册的源名在这里已经回退成默认源。
async fn set_routes(
    State(state): State<AppState>,
    Json(body): Json<serde_json::Value>,
) -> AppResult<Json<HashMap<String, String>>> {
    let obj = body.as_object().ok_or(AppError::ValidationRequired)?;
    let mut map: HashMap<String, String> = HashMap::with_capacity(obj.len());
    for (capability, provider) in obj {
        let provider = provider.as_str().ok_or(AppError::ValidationRequired)?;
        map.insert(capability.clone(), provider.to_string());
    }
    let effective = state.data_sources.set_routes(&map).await?;
    Ok(Json(effective))
}

/// `POST /api/v1/data-sources/:name/key` —— 先探后存。
///
/// 探测失败 → `400 data_source.key_invalid`, **不落盘**。
async fn save_key(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<KeyBody>,
) -> AppResult<Json<serde_json::Value>> {
    let api_key = body.api_key.trim();
    if api_key.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    let masked = state.data_sources.save_key(&name, api_key).await?;
    Ok(Json(json!({
        "ok": true,
        "api_key_masked": masked,
        "provider": provider_card(&state, &name).await,
    })))
}

/// `DELETE /api/v1/data-sources/:name/key` —— 清除界面配置的凭据。
///
/// 环境变量里的 Key 仍然生效 —— 界面只能覆盖, 不能抹掉部署配置。
async fn clear_key(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    state.data_sources.clear_key(&name).await?;
    Ok(Json(json!({
        "ok": true,
        "provider": provider_card(&state, &name).await,
    })))
}

/// `POST /api/v1/data-sources/:name/test` —— 试拉。
///
/// 只读上游, **不写任何数据**。
async fn test_source(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<TestBody>,
) -> AppResult<Json<serde_json::Value>> {
    let dataset = Dataset::from_id(&body.dataset).ok_or(AppError::ValidationRequired)?;
    let source = state
        .data_sources
        .registry()
        .get(&name)
        .await
        .ok_or(AppError::NotFoundDataSource)?;
    if !source.supports(dataset) {
        return Err(AppError::DataSourceUnsupported(format!(
            "{name} 未声明数据集 {}",
            dataset.id()
        )));
    }
    let rows = pull_rows(&source, dataset, &body.codes).await?;
    let columns = columns_of(&rows);
    let preview: Vec<serde_json::Value> = rows.iter().take(PREVIEW_ROWS).cloned().collect();
    Ok(Json(json!({
        "provider": source.name(),
        "dataset": dataset.id(),
        "rows": rows.len(),
        "columns": columns,
        "preview": preview,
    })))
}

/// `POST /api/v1/data-sources/reload` —— 重新加载内置源与路由表。
async fn reload(State(state): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    state.data_sources.reload_all().await?;
    Ok(Json(sources_payload(&state).await))
}

// ─── 请求体 ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct KeyBody {
    api_key: String,
}

#[derive(Debug, Deserialize)]
struct TestBody {
    /// 数据集 id(Dataset 的 snake_case 名)。
    dataset: String,
    /// 试拉标的 —— 省略时用默认标的。
    #[serde(default)]
    codes: Vec<String>,
}

// ─── 内部工具 ───────────────────────────────────────────────

/// 源列表的响应体。
async fn sources_payload(state: &AppState) -> serde_json::Value {
    json!({
        "providers": state.data_sources.list_providers().await,
        // 内置源没有「加载失败」的概念 —— 逐个注册失败只记日志, 不拖垮其它源。
        "errors": Vec::<String>::new(),
    })
}

/// 取某个源的卡片(刷新后的状态)。
async fn provider_card(state: &AppState, name: &str) -> Option<ProviderInfo> {
    state
        .data_sources
        .list_providers()
        .await
        .into_iter()
        .find(|p| p.name == name)
}

/// 试拉 —— 按数据集取若干行, 统一成 JSON 行。
async fn pull_rows(
    source: &Arc<dyn MarketSource>,
    dataset: Dataset,
    codes: &[String],
) -> AppResult<Vec<serde_json::Value>> {
    let code = codes
        .first()
        .cloned()
        .unwrap_or_else(|| DEFAULT_PROBE_CODE.to_string());
    let rows: Vec<serde_json::Value> = match dataset {
        Dataset::Realtime => {
            let quotes = if codes.is_empty() {
                source.snapshot(PREVIEW_ROWS as u32).await?
            } else {
                source.quotes_batch(codes).await?
            };
            quotes.iter().map(to_value).collect()
        }
        Dataset::Indices => source.indices().await?.iter().map(to_value).collect(),
        Dataset::Kline => source
            .kline(&code, crate::services::kline::PERIOD_DAY, None, None)
            .await?
            .bars
            .iter()
            .map(to_value)
            .collect(),
        Dataset::DailyBars => source
            .daily_bars_batch(std::slice::from_ref(&code), 30)
            .await?
            .iter()
            .map(to_value)
            .collect(),
        Dataset::Intraday => source.intraday(&code).await?.iter().map(to_value).collect(),
        Dataset::Financials => vec![to_value(&source.financials(&code).await?)],
        Dataset::AdjFactor => source
            .adj_factors(std::slice::from_ref(&code))
            .await?
            .rows
            .iter()
            .map(to_value)
            .collect(),
        Dataset::Stats => vec![to_value(&source.stats().await?)],
        Dataset::Rank => source
            .rank("gainers", PREVIEW_ROWS as u32)
            .await?
            .items
            .iter()
            .map(to_value)
            .collect(),
        Dataset::Boards => source
            .board_constituents()
            .await?
            .iter()
            .map(to_value)
            .collect(),
        Dataset::Instruments => source
            .instruments_batch(std::slice::from_ref(&code))
            .await?
            .iter()
            .map(to_value)
            .collect(),
    };
    Ok(rows)
}

/// 序列化成一行 JSON。
fn to_value<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// 所有行出现过的列(按首次出现顺序)。
fn columns_of(rows: &[serde_json::Value]) -> Vec<String> {
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        for key in obj.keys() {
            if !columns.iter().any(|c| c == key) {
                columns.push(key.clone());
            }
        }
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use tower::ServiceExt;

    /// 打一个请求, 只看状态码。
    async fn probe(app: Router, method: &str, uri: &str, body: &str) -> StatusCode {
        let m: Method = method.parse().unwrap();
        app.oneshot(
            Request::builder()
                .method(m)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn every_documented_path_is_registered() {
        let state = AppState::dummy();
        let app = router(state.clone()).with_state(state);
        // 方法不匹配 → 405(路由已注册); 未注册的路径 → 404。
        assert_eq!(
            probe(app.clone(), "POST", "/capability-matrix", "{}").await,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            probe(app.clone(), "GET", "/routes", "{}").await,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            probe(app.clone(), "GET", "/fuyao/key", "{}").await,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            probe(app.clone(), "POST", "/fuyao/test", "{}").await,
            // 缺 `dataset` 字段 → axum 的 Json 提取器拒收(422)。
            StatusCode::UNPROCESSABLE_ENTITY,
        );
        assert_eq!(
            probe(app.clone(), "POST", "/fuyao/test", r#"{"dataset":"nope"}"#).await,
            // 未知 dataset 名 → 400 validation.required(拼写错误必须让用户看见)。
            StatusCode::BAD_REQUEST,
        );
        // 完全不存在的路径 → 404。
        assert_eq!(
            probe(app.clone(), "GET", "/fuyao/nope", "{}").await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn unknown_dataset_in_routes_is_rejected() {
        let state = AppState::dummy();
        let app = router(state.clone()).with_state(state);
        // 未知 dataset 名是拼写错误 —— 必须让用户看见(400 validation.required)。
        let status = probe(app, "PUT", "/routes", r#"{"nope":"tickflow"}"#).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
