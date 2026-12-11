//! 用户因子的数据契约（方案 §6.8 / §9.1）。
//!
//! 内置目录因子**不进表**（`base` / `virtual` 只在代码里）；用户因子一律
//! `custom`（Polars 表达式）或 `composite`（成员加权）。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::services::factor::spec::{FactorDirection, FactorStatus, FactorUnit};

/// 用户因子的一行（`factor_defs`）。
#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct UserFactorRow {
    pub user_id: Uuid,
    pub factor_id: String,
    pub version: i32,
    pub label: String,
    pub group_key: String,
    pub kind: String,
    pub formula_text: String,
    pub lang: String,
    pub direction: String,
    pub unit: String,
    pub status: String,
    pub asset_types: Vec<String>,
    pub dependencies: Vec<String>,
    pub warmup_bars: i32,
    pub pit: String,
    pub components: Option<serde_json::Value>,
    pub tags: Vec<String>,
    pub archived_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// 用户因子的**当前定义**（不带归属信息）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserFactorDef {
    pub factor_id: String,
    pub version: i32,
    pub label: String,
    pub group_key: String,
    /// `custom` / `composite`。
    pub kind: String,
    /// Polars 表达式文本（`composite` 时是自动生成的展示式）。
    pub formula_text: String,
    pub lang: String,
    pub direction: String,
    pub unit: String,
    pub status: String,
    pub asset_types: Vec<String>,
    pub dependencies: Vec<String>,
    pub warmup_bars: i32,
    pub pit: String,
    pub components: Option<serde_json::Value>,
    pub tags: Vec<String>,
    pub archived_at: Option<DateTime<Utc>>,
}

impl UserFactorRow {
    /// The user-owned definition (without the owner id).
    pub fn to_def(&self) -> UserFactorDef {
        UserFactorDef {
            factor_id: self.factor_id.clone(),
            version: self.version,
            label: self.label.clone(),
            group_key: self.group_key.clone(),
            kind: self.kind.clone(),
            formula_text: self.formula_text.clone(),
            lang: self.lang.clone(),
            direction: self.direction.clone(),
            unit: self.unit.clone(),
            status: self.status.clone(),
            asset_types: self.asset_types.clone(),
            dependencies: self.dependencies.clone(),
            warmup_bars: self.warmup_bars,
            pit: self.pit.clone(),
            components: self.components.clone(),
            tags: self.tags.clone(),
            archived_at: self.archived_at,
        }
    }
}

impl UserFactorDef {
    /// The direction as an enum.
    pub fn direction_enum(&self) -> FactorDirection {
        FactorDirection::parse(&self.direction).unwrap_or(FactorDirection::Unknown)
    }

    /// The status as an enum.
    pub fn status_enum(&self) -> FactorStatus {
        match self.status.as_str() {
            "active" => FactorStatus::Active,
            "watch" => FactorStatus::Watch,
            "retired" => FactorStatus::Retired,
            _ => FactorStatus::Draft,
        }
    }

    /// The unit as an enum.
    pub fn unit_enum(&self) -> FactorUnit {
        match self.unit.as_str() {
            "ratio" => FactorUnit::Ratio,
            "percent" => FactorUnit::Percent,
            "price" => FactorUnit::Price,
            "volume" => FactorUnit::Volume,
            "amount" => FactorUnit::Amount,
            "score" => FactorUnit::Score,
            _ => FactorUnit::None,
        }
    }

    /// Whether the factor is archived.
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// 新建 / 更新用户因子的请求体。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactorDefInput {
    /// The factor id — `uf_*` or `cf_*`.
    pub factor_id: String,
    pub label: String,
    pub group_key: String,
    /// `custom`（默认）或 `composite`。
    #[serde(default)]
    pub kind: Option<String>,
    /// Polars 表达式文本（`composite` 时可空）。
    #[serde(default)]
    pub formula_text: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub asset_types: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// 复合因子的成员与权重。
    #[serde(default)]
    pub components: Option<serde_json::Value>,
}

/// 状态流转的请求体。
#[derive(Debug, Clone, Deserialize)]
pub struct FactorStatusInput {
    /// `draft` / `active` / `watch` / `retired`。
    pub status: String,
}
