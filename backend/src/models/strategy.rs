//! Strategy HTTP payloads.
//!
//! The wire format mirrors the strategy documents on disk, plus the
//! per-user adjustments the settings dialog manages.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::strategy::engine::{RunAllEntry, RunAllError, StrategyRow};
use crate::services::strategy::overrides::OverridePayload;
use crate::services::strategy::registry::LoadError;
use crate::services::strategy::types::{
    BasicFilter, ParamSpec, Params, ScoreDirection, StrategyCondition,
};

/// A strategy as the pool lists it.
#[derive(Debug, Clone, Serialize)]
pub struct PoolStrategy {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `technical` / `pattern` / `custom`.
    pub category: String,
    /// The Chinese label of the category.
    pub category_label: String,
    pub tags: Vec<String>,
    /// `系统` for the built-ins, the owner's nickname otherwise.
    pub author: String,
    /// `builtin` / `custom` / `ai` / `composite`.
    pub source: String,
    pub is_public: bool,
    /// The caller may edit and delete this strategy.
    pub can_edit: bool,
    pub star_count: usize,
    /// The caller starred this strategy.
    pub starred: bool,
    /// When the caller last ran it.
    pub last_run_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub asset_types: Vec<String>,
    pub timeframes: Vec<String>,
    pub research_only: bool,
    pub params: Vec<ParamSpec>,
    pub scoring: BTreeMap<String, f64>,
    pub scoring_directions: BTreeMap<String, ScoreDirection>,
}

/// Response of `GET /strategies`.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyListResponse {
    pub items: Vec<PoolStrategy>,
    /// Files that failed to load, with the reason.
    pub load_errors: Vec<LoadError>,
}

/// Response of `GET /strategies/:id`.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyDetailResponse {
    #[serde(flatten)]
    pub strategy: PoolStrategy,
    /// The effective parameter values (defaults merged with the user's
    /// overrides).
    pub params_defaults: Params,
    /// The effective baseline filter.
    pub basic_filter: BasicFilter,
    pub stop_loss: Option<f64>,
    pub max_hold_days: Option<i64>,
    pub display_limit: Option<usize>,
    pub entry: Option<StrategyCondition>,
    pub exit: Option<StrategyCondition>,
    /// The strategy document — what the JSON editor shows.
    pub document: Value,
    /// Present for composite strategies — the children they merge.
    pub composite_children: Option<Vec<CompositeChild>>,
}

/// One child of a composite strategy.
#[derive(Debug, Clone, Serialize)]
pub struct CompositeChild {
    pub id: String,
    pub name: String,
    pub source: String,
    pub weight: f64,
}

/// The body of the pool write endpoints.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PoolStrategyInput {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub is_public: Option<bool>,
    /// The engine part of the strategy document.
    #[serde(default)]
    pub document: Value,
}

/// Body of `POST /strategies/run`.
#[derive(Debug, Clone, Deserialize)]
pub struct RunStrategyRequest {
    pub strategy_id: String,
    #[serde(default)]
    pub params: Option<Params>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub order_by: Option<String>,
    #[serde(default)]
    pub descending: Option<bool>,
}

/// Response of `POST /strategies/run`.
#[derive(Debug, Clone, Serialize)]
pub struct RunStrategyResponse {
    pub strategy_id: String,
    pub as_of: NaiveDate,
    pub rows: Vec<StrategyRow>,
    /// Number of matches before the result was truncated.
    pub total: usize,
    /// Effective weights of the scoring factors.
    pub weights: BTreeMap<String, f64>,
    pub elapsed_ms: i64,
}

/// Body of `POST /strategies/run_all`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunAllRequest {
    #[serde(default)]
    pub asset_type: Option<String>,
    #[serde(default)]
    pub timeframe: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    /// ★ 只跑**这些**策略（方案 §10.3 的 `screener/run_all` 契约）。
    ///
    ///   `None` = 跑全部匹配的策略；`Some(vec![])` = **一个都不跑**
    ///   （空集与「没给」是两件事 —— 前端「策略池」弹窗里取消了勾选，
    ///   就该什么都不跑，而不是退化成「全跑」）。
    #[serde(default)]
    pub strategy_ids: Option<Vec<String>>,
}

/// Response of `POST /strategies/run_all`.
#[derive(Debug, Clone, Serialize)]
pub struct RunAllResponse {
    pub as_of: Option<NaiveDate>,
    pub results: BTreeMap<String, RunAllEntry>,
    pub errors: Vec<RunAllError>,
}

/// One strategy in the cached-results payload.
#[derive(Debug, Clone, Serialize)]
pub struct CachedStrategyEntry {
    pub total: usize,
    pub elapsed_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<StrategyRow>>,
    /// The trading day this entry was computed on.
    ///
    /// ★ 摘要里**每个策略的日期可以不同**（各自最近一次跑的那天）——
    ///   没有这一条，页面上「239 只」看不出它是哪天算的。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade_date: Option<NaiveDate>,
}

/// Response of `GET /strategies/cached`.
#[derive(Debug, Clone, Serialize)]
pub struct CachedResponse {
    pub as_of: Option<NaiveDate>,
    pub results: BTreeMap<String, CachedStrategyEntry>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Response of `GET /strategies/cached-result/:id`.
#[derive(Debug, Clone, Serialize)]
pub struct CachedResultResponse {
    pub strategy_id: String,
    pub as_of: Option<NaiveDate>,
    pub total: usize,
    pub rows: Vec<StrategyRow>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Body of `POST` / `PATCH /strategies/config`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StrategyConfigRequest {
    pub strategy_id: String,
    #[serde(flatten)]
    pub payload: OverridePayload,
}

/// Response of the config endpoints — the stored overrides.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyConfigResponse {
    pub strategy_id: String,
    pub payload: OverridePayload,
}

/// Response of the star endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct StarResponse {
    pub strategy_id: String,
    pub starred: bool,
    pub star_count: usize,
}
