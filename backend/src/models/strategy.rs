//! Strategy domain types — Issue #14 (SPEC §4.7).
//!
//! The DB table (see `init_db.sql` 003 block) stores `definition` and
//! `params_schema` as JSONB; we mirror them as typed Rust structures
//! on the wire so unknown shapes fail at the JSON boundary.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrategyType {
    Visual,
    Python,
}

#[derive(Debug, Clone, Serialize)]
pub struct Strategy {
    pub id: Uuid,
    /// `None` for built-ins — distinguishes them at the JSON boundary
    /// so the FE can render the read-only badge (Issue #23 AC §3).
    pub owner_id: Option<Uuid>,
    pub name: String,
    pub description: Option<String>,
    pub r#type: StrategyType,
    pub is_public: bool,
    pub definition: Value,
    pub params_schema: Value,
    pub version: String,
    pub tags: Vec<String>,
    pub star_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Manual `FromRow` so we can convert the DB's `varchar` `type` into
/// the `StrategyType` enum without writing a full sqlx `Type` impl.
impl<'r> FromRow<'r, sqlx::postgres::PgRow> for Strategy {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row;
        let type_str: String = row.try_get("type")?;
        let r#type = match type_str.as_str() {
            "visual" => StrategyType::Visual,
            "python" => StrategyType::Python,
            other => {
                return Err(sqlx::Error::ColumnDecode {
                    index: "type".into(),
                    source: Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("unknown strategy type `{other}`"),
                    )),
                });
            }
        };
        Ok(Self {
            id: row.try_get("id")?,
            owner_id: row.try_get("owner_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            r#type,
            is_public: row.try_get("is_public")?,
            definition: row.try_get("definition")?,
            params_schema: row.try_get("params_schema")?,
            version: row.try_get("version")?,
            tags: row.try_get("tags")?,
            star_count: row.try_get("star_count")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyDetail {
    #[serde(flatten)]
    pub strategy: Strategy,
    /// True iff this is a built-in (`owner_id IS NULL`).
    pub is_builtin: bool,
    /// True iff the caller owns this strategy (controls edit/delete).
    pub is_owner: bool,
}

/// Per-leaf schema entry — matches the SPEC §4.7 JSON shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSchemaEntry {
    pub r#type: String, // "int" | "float" | "select"
    pub default: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<ParamOption>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamOption {
    pub label: String,
    pub value: Value,
}

/// Body of `POST /strategies`.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateStrategyInput {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub r#type: StrategyType,
    pub definition: Value,
    #[serde(default)]
    pub params_schema: Value,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_is_public")]
    pub is_public: bool,
}

fn default_is_public() -> bool {
    true
}

/// Body of `PUT /strategies/:id` — every field optional.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateStrategyInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub r#type: Option<StrategyType>,
    #[serde(default)]
    pub definition: Option<Value>,
    #[serde(default)]
    pub params_schema: Option<Value>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub is_public: Option<bool>,
}

/// Body of `POST /strategies/:id/run`.
#[derive(Debug, Clone, Deserialize)]
pub struct RunStrategyInput {
    pub params: Value,
    #[serde(default)]
    pub date: Option<String>,
}

/// One matched stock — Issue #14.7.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyHitDetail {
    pub code: String,
    pub name: String,
    pub price: Option<f64>,
    pub change_pct: Option<f64>,
    pub reasons: Vec<String>,
}

/// Response of `POST /strategies/:id/run`.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyRunResult {
    pub date: String,
    pub matched_count: usize,
    pub matched_codes: Vec<String>,
    pub details: Vec<StrategyHitDetail>,
    /// `"partial"` when the per-request 5s cap fired (Issue #14.5).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// `POST /strategies/:id/star` and `/unstar` response.
#[derive(Debug, Clone, Serialize)]
pub struct StarCountResponse {
    pub star_count: i32,
}

/// Validate the user-supplied params payload against the schema
/// (Issue #14.3). Mirrors the front-end validator so a regression in
/// either side is caught early.
pub fn validate_params_against_schema(schema: &Value, values: &Value) -> Result<(), String> {
    let schema_obj = schema
        .as_object()
        .ok_or_else(|| "params_schema must be an object".to_string())?;
    let values_obj = match values.as_object() {
        Some(o) => o,
        None => return Ok(()), // empty params → no validation
    };
    for (name, spec_val) in schema_obj {
        let entry: ParamSchemaEntry = serde_json::from_value(spec_val.clone())
            .map_err(|e| format!("invalid schema for `{name}`: {e}"))?;
        let provided = values_obj.get(name);
        match entry.r#type.as_str() {
            "int" | "float" => {
                let n = match provided {
                    Some(v) => v
                        .as_f64()
                        .ok_or_else(|| format!("`{name}` must be a number"))?,
                    None => continue, // optional — leave default in place
                };
                if let Some(min) = entry.min {
                    if n < min {
                        return Err(format!("`{name}` must be ≥ {min}"));
                    }
                }
                if let Some(max) = entry.max {
                    if n > max {
                        return Err(format!("`{name}` must be ≤ {max}"));
                    }
                }
            }
            "select" => {
                if provided.is_none() {
                    continue;
                }
                let allowed: Vec<String> = entry
                    .options
                    .as_ref()
                    .map(|o| o.iter().map(|p| p.value.to_string()).collect())
                    .unwrap_or_default();
                if !allowed.contains(&provided.unwrap().to_string()) {
                    return Err(format!("`{name}` is not a valid option"));
                }
            }
            other => return Err(format!("unknown param type `{other}` for `{name}`")),
        }
    }
    Ok(())
}

/// The five built-in strategies from PRD §5.6 (Issue #14.1).
/// `owner_id = NULL` per SPEC §3.4 — they're public seed rows.
pub const BUILT_IN_COUNT: usize = 5;

/// Returns the canonical list of 5 built-in seeds. Inserted on first
/// start of every environment; the service no-ops when the row already
/// exists by name.
pub fn built_in_seeds() -> Vec<(
    &'static str,
    &'static str,
    &'static str,
    Value,
    Value,
    &'static [&'static str],
)> {
    vec![
        (
            "放量突破 20 日均线",
            "放量突破近 20 日最高价，且 5 日均量 ≥ 2 × 20 日均量",
            "visual",
            json!({
                "kind": "and",
                "children": [
                    {
                        "kind": "leaf",
                        "indicator": "price_break",
                        "op": "gt",
                        "than": 0.0,
                        "params": {"period": 20}
                    },
                    {
                        "kind": "leaf",
                        "indicator": "vol_ratio",
                        "op": "ge",
                        "than": 2.0,
                        "params": {"short": 5, "long": 20}
                    }
                ]
            }),
            json!({
                "period": {
                    "type": "int", "default": 20, "min": 5, "max": 250,
                    "description": "突破周期"
                },
                "vol_ratio": {
                    "type": "float", "default": 2.0, "min": 1.0, "max": 5.0,
                    "description": "量比阈值"
                }
            }),
            &["量价", "突破"],
        ),
        (
            "MACD 金叉",
            "DIF 上穿 DEA (柱状由负转正)",
            "visual",
            json!({
                "kind": "leaf",
                "indicator": "macd_cross",
                "op": "gt",
                "than": 0.0
            }),
            json!({}),
            &["MACD", "趋势"],
        ),
        (
            "海龟通道突破",
            "收盘价突破 20 日最高价（海龟经典）",
            "visual",
            json!({
                "kind": "leaf",
                "indicator": "price_break",
                "op": "gt",
                "than": 0.0,
                "params": {"period": 20}
            }),
            json!({
                "period": {
                    "type": "int", "default": 20, "min": 5, "max": 60,
                    "description": "突破周期"
                }
            }),
            &["突破", "趋势"],
        ),
        (
            "量价齐升",
            "近 5 日均量 ≥ 2 × 20 日均量 且 当日收阳",
            "visual",
            json!({
                "kind": "and",
                "children": [
                    {
                        "kind": "leaf",
                        "indicator": "vol_ratio",
                        "op": "ge",
                        "than": 2.0,
                        "params": {"short": 5, "long": 20}
                    }
                ]
            }),
            json!({
                "short": {
                    "type": "int", "default": 5, "min": 1, "max": 60,
                    "description": "短周期均量"
                },
                "long": {
                    "type": "int", "default": 20, "min": 5, "max": 250,
                    "description": "长周期均量"
                }
            }),
            &["量价"],
        ),
        (
            "低估值高分红",
            "PE < 行业均值 且 股息率 ≥ 3%",
            "visual",
            json!({
                "kind": "and",
                "children": []
            }),
            json!({}),
            &["价值", "红利"],
        ),
    ]
}
