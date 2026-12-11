//! Strategy definition types.
//!
//! A strategy is a declarative JSON document: parameters, a basic filter,
//! an entry/exit condition tree, and a scoring table. Nothing in this
//! module executes user-supplied code — the engine evaluates the tree
//! against values produced by the factor registry.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which entry point a `.py` strategy declares (方案 §7.0).
///
/// ★ The carrier is a **`.py` file** — the JSON condition tree is the
///   legacy backend and is kept only for the strategies that have not been
///   migrated yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBackend {
    /// The default backend — `filter(df, params) -> pl.Expr`.
    #[default]
    PolarsExpr,
    /// `filter_history(df, params) -> pl.DataFrame`.
    PythonHistoryLegacy,
    /// The dense-matrix backend — **not supported this round**.
    MatrixNative,
    /// A declarative composite — no entry point at all.
    Composite,
    /// The minute backend — **not supported this round**.
    MinuteFilter,
}

impl ExecutionBackend {
    /// The wire form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PolarsExpr => "polars_expr",
            Self::PythonHistoryLegacy => "python_history_legacy",
            Self::MatrixNative => "matrix_native",
            Self::Composite => "composite",
            Self::MinuteFilter => "minute_filter",
        }
    }

    /// Parse the wire form.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "polars_expr" => Some(Self::PolarsExpr),
            "python_history_legacy" => Some(Self::PythonHistoryLegacy),
            "matrix_native" => Some(Self::MatrixNative),
            "composite" => Some(Self::Composite),
            "minute_filter" => Some(Self::MinuteFilter),
            _ => None,
        }
    }

    /// The entry point the backend must declare — `None` for the backends
    /// that declare no code at all.
    pub fn required_entry_point(self) -> Option<&'static str> {
        match self {
            Self::PolarsExpr => Some("filter"),
            Self::PythonHistoryLegacy => Some("filter_history"),
            Self::MinuteFilter => Some("filter_minute_history"),
            Self::MatrixNative | Self::Composite => None,
        }
    }

    /// Whether this backend is implemented in this round (§7.0).
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            Self::PolarsExpr | Self::PythonHistoryLegacy | Self::Composite
        )
    }

    /// The default — the expression backend.
    pub fn default_backend() -> Self {
        Self::PolarsExpr
    }
}

/// Free-form parameter bag. Keys are parameter ids declared by the
/// strategy; values are JSON scalars.
pub type Params = BTreeMap<String, Value>;

/// Declared type of a strategy parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Int,
    Float,
    Select,
    Bool,
}

/// One option of a `select` parameter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamOption {
    pub label: String,
    pub value: Value,
}

/// Declaration of a single tunable parameter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSpec {
    pub id: String,
    pub label: String,
    pub r#type: ParamType,
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub options: Vec<ParamOption>,
    pub description: String,
}

impl ParamSpec {
    /// The declared default, coerced to the declared type. A default that
    /// cannot be coerced falls back to the type's zero value.
    pub fn default_value(&self) -> Value {
        match self.r#type {
            ParamType::Int => Value::from(self.default.as_i64().unwrap_or(0)),
            ParamType::Float => Value::from(self.default.as_f64().unwrap_or(0.0)),
            ParamType::Bool => Value::from(self.default.as_bool().unwrap_or(false)),
            ParamType::Select => self.default.clone(),
        }
    }
}

/// Normalize the `params` field of a strategy document into the canonical
/// list form. A list is taken as-is; a map is treated as `id → spec`;
/// anything else degrades to an empty list instead of failing the load.
pub fn normalize_params(raw: &Value) -> Vec<ParamSpec> {
    match raw {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let spec = param_spec_from_value(item)?;
                if spec.id.is_empty() {
                    return None;
                }
                Some(spec)
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter_map(|(id, spec)| {
                let mut s = param_spec_from_value(spec)?;
                s.id = id.clone();
                if s.label.is_empty() {
                    s.label = id.clone();
                }
                Some(s)
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn param_spec_from_value(raw: &Value) -> Option<ParamSpec> {
    let obj = raw.as_object()?;
    let r#type = match obj.get("type").and_then(|v| v.as_str()) {
        Some("int") => ParamType::Int,
        Some("float") => ParamType::Float,
        Some("select") => ParamType::Select,
        Some("bool") => ParamType::Bool,
        _ => ParamType::Float,
    };
    let options = obj
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|o| ParamOption {
                    label: o
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    value: o.get("value").cloned().unwrap_or(Value::Null),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ParamSpec {
        label: obj
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        id: obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        r#type,
        default: obj.get("default").cloned().unwrap_or(Value::Null),
        min: obj.get("min").and_then(|v| v.as_f64()),
        max: obj.get("max").and_then(|v| v.as_f64()),
        options,
        description: obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

/// Comparison operators available on a condition leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparator {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
    Ne,
}

impl Comparator {
    pub fn apply(self, lhs: f64, rhs: f64) -> bool {
        match self {
            Comparator::Gt => lhs > rhs,
            Comparator::Ge => lhs >= rhs,
            Comparator::Lt => lhs < rhs,
            Comparator::Le => lhs <= rhs,
            Comparator::Eq => (lhs - rhs).abs() < f64::EPSILON,
            Comparator::Ne => (lhs - rhs).abs() >= f64::EPSILON,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Comparator::Gt => ">",
            Comparator::Ge => ">=",
            Comparator::Lt => "<",
            Comparator::Le => "<=",
            Comparator::Eq => "==",
            Comparator::Ne => "!=",
        }
    }
}

/// Direction a scoring factor is read in. `low` means a smaller raw value
/// scores higher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreDirection {
    High,
    Low,
}

/// A leaf condition: compare one factor against a constant or another
/// factor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionLeaf {
    pub factor: String,
    pub op: Comparator,
    /// The threshold — a number, or a `$name` reference to a strategy
    /// parameter that is resolved before the tree is evaluated.
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub value_factor: Option<String>,
    #[serde(default)]
    pub params: Params,
}

/// A crossing condition: the factor moved above (or below) the other
/// factor on the latest bar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionCross {
    pub factor: String,
    pub other: String,
    #[serde(default = "default_cross_direction")]
    pub direction: CrossDirection,
    #[serde(default)]
    pub params: Params,
}

fn default_cross_direction() -> CrossDirection {
    CrossDirection::Above
}

/// Which side of the crossing counts as a hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossDirection {
    Above,
    Below,
}

/// A condition tree node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StrategyCondition {
    And { children: Vec<StrategyCondition> },
    Or { children: Vec<StrategyCondition> },
    Leaf(ConditionLeaf),
    Cross(ConditionCross),
}

impl StrategyCondition {
    /// Collect every factor id referenced by the subtree together with the
    /// parameter overrides used at each reference.
    pub fn collect_factors(&self, out: &mut Vec<(String, Params)>) {
        match self {
            StrategyCondition::And { children } | StrategyCondition::Or { children } => {
                for c in children {
                    c.collect_factors(out);
                }
            }
            StrategyCondition::Leaf(leaf) => out.push((leaf.factor.clone(), leaf.params.clone())),
            StrategyCondition::Cross(cross) => {
                out.push((cross.factor.clone(), cross.params.clone()));
                out.push((cross.other.clone(), cross.params.clone()));
            }
        }
    }
}

/// Replace a `$name` reference with the value of the strategy parameter
/// `name`. Values that are not references are returned unchanged.
pub fn substitute_value(value: &Value, params: &Params) -> Value {
    let Value::String(text) = value else {
        return value.clone();
    };
    let Some(name) = text.strip_prefix('$') else {
        return value.clone();
    };
    match params.get(name) {
        Some(Value::Number(n)) => Value::from(n.as_f64().unwrap_or(0.0)),
        Some(other) => other.clone(),
        None => Value::from(0.0),
    }
}

/// Substitute the parameter references of a condition tree.
pub fn substitute_params(cond: &StrategyCondition, params: &Params) -> StrategyCondition {
    match cond {
        StrategyCondition::And { children } => StrategyCondition::And {
            children: children
                .iter()
                .map(|c| substitute_params(c, params))
                .collect(),
        },
        StrategyCondition::Or { children } => StrategyCondition::Or {
            children: children
                .iter()
                .map(|c| substitute_params(c, params))
                .collect(),
        },
        StrategyCondition::Leaf(leaf) => {
            let mut leaf = leaf.clone();
            leaf.params = leaf
                .params
                .iter()
                .map(|(k, v)| (k.clone(), substitute_value(v, params)))
                .collect();
            leaf.value = leaf.value.as_ref().map(|v| substitute_value(v, params));
            StrategyCondition::Leaf(leaf)
        }
        StrategyCondition::Cross(cross) => {
            let mut cross = cross.clone();
            cross.params = cross
                .params
                .iter()
                .map(|(k, v)| (k.clone(), substitute_value(v, params)))
                .collect();
            StrategyCondition::Cross(cross)
        }
    }
}

/// Baseline filters applied before the strategy's own conditions.
///
/// Every field is optional so the three merge levels (engine default →
/// strategy declaration → user override) can be applied field by field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BasicFilter {
    #[serde(default)]
    pub price_min: Option<f64>,
    #[serde(default)]
    pub price_max: Option<f64>,
    #[serde(default)]
    pub market_cap_min: Option<f64>,
    #[serde(default)]
    pub market_cap_max: Option<f64>,
    #[serde(default)]
    pub float_cap_min: Option<f64>,
    #[serde(default)]
    pub amount_min: Option<f64>,
    #[serde(default)]
    pub amount_max: Option<f64>,
    #[serde(default)]
    pub turnover_pct_min: Option<f64>,
    #[serde(default)]
    pub turnover_pct_max: Option<f64>,
    #[serde(default)]
    pub exclude_st: Option<bool>,
    #[serde(default)]
    pub boards: Option<Vec<String>>,
}

impl BasicFilter {
    /// Overlay `other` on top of `self`; every field present in `other`
    /// wins, the rest is inherited.
    pub fn merge(&self, other: &BasicFilter) -> BasicFilter {
        BasicFilter {
            price_min: other.price_min.or(self.price_min),
            price_max: other.price_max.or(self.price_max),
            market_cap_min: other.market_cap_min.or(self.market_cap_min),
            market_cap_max: other.market_cap_max.or(self.market_cap_max),
            float_cap_min: other.float_cap_min.or(self.float_cap_min),
            amount_min: other.amount_min.or(self.amount_min),
            amount_max: other.amount_max.or(self.amount_max),
            turnover_pct_min: other.turnover_pct_min.or(self.turnover_pct_min),
            turnover_pct_max: other.turnover_pct_max.or(self.turnover_pct_max),
            exclude_st: other.exclude_st.or(self.exclude_st),
            boards: other.boards.clone().or_else(|| self.boards.clone()),
        }
    }

    /// The engine-wide baseline every strategy inherits.
    pub fn engine_defaults() -> BasicFilter {
        BasicFilter {
            price_min: Some(3.0),
            price_max: Some(300.0),
            market_cap_min: Some(1_000_000_000.0),
            amount_min: Some(20_000_000.0),
            exclude_st: Some(true),
            boards: Some(vec![
                "main".to_string(),
                "gem".to_string(),
                "star".to_string(),
                "bse".to_string(),
            ]),
            ..Default::default()
        }
    }
}

/// The kind of a strategy — how the pool groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrategyCategory {
    /// A technical setup built from indicators.
    Technical,
    /// A chart pattern.
    Pattern,
    /// A strategy the user wrote.
    Custom,
}

impl StrategyCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            StrategyCategory::Technical => "technical",
            StrategyCategory::Pattern => "pattern",
            StrategyCategory::Custom => "custom",
        }
    }

    /// The Chinese label the pool shows.
    pub fn label(self) -> &'static str {
        match self {
            StrategyCategory::Technical => "技术",
            StrategyCategory::Pattern => "形态",
            StrategyCategory::Custom => "自定义",
        }
    }

    /// Parse a category, defaulting to `technical` for unknown values.
    pub fn parse(raw: &str) -> StrategyCategory {
        match raw.trim().to_lowercase().as_str() {
            "pattern" | "形态" => StrategyCategory::Pattern,
            "custom" | "自定义" => StrategyCategory::Custom,
            _ => StrategyCategory::Technical,
        }
    }
}

impl Default for StrategyCategory {
    fn default() -> Self {
        StrategyCategory::Technical
    }
}

/// Where a strategy came from. Built-ins are read-only; the others live
/// in the user-writable directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrategySource {
    Builtin,
    Custom,
    Ai,
    Composite,
}

impl StrategySource {
    pub fn as_str(self) -> &'static str {
        match self {
            StrategySource::Builtin => "builtin",
            StrategySource::Custom => "custom",
            StrategySource::Ai => "ai",
            StrategySource::Composite => "composite",
        }
    }

    pub fn from_dir_name(name: &str) -> Option<StrategySource> {
        match name {
            "builtin" => Some(StrategySource::Builtin),
            "custom" => Some(StrategySource::Custom),
            "ai" => Some(StrategySource::Ai),
            "composite" => Some(StrategySource::Composite),
            _ => None,
        }
    }

    /// Whether users may delete strategies from this directory.
    pub fn is_user_writable(self) -> bool {
        matches!(
            self,
            StrategySource::Custom | StrategySource::Ai | StrategySource::Composite
        )
    }
}

/// The full strategy document as stored on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyDefinition {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub asset_types: Vec<String>,
    pub timeframes: Vec<String>,
    /// Free-form labels — the pool filters by them.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The kind of strategy — the pool groups by it.
    #[serde(default)]
    pub category: StrategyCategory,
    #[serde(default)]
    pub research_only: bool,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    #[serde(default)]
    pub basic_filter: BasicFilter,
    #[serde(default)]
    pub entry: Option<StrategyCondition>,
    #[serde(default)]
    pub exit: Option<StrategyCondition>,
    #[serde(default)]
    pub stop_loss: Option<f64>,
    #[serde(default)]
    pub take_profit: Option<f64>,
    #[serde(default)]
    pub max_hold_days: Option<i64>,
    #[serde(default)]
    pub lookback_days: Option<usize>,
    #[serde(default)]
    pub scoring: BTreeMap<String, f64>,
    #[serde(default)]
    pub scoring_directions: BTreeMap<String, ScoreDirection>,
    /// Which backend evaluates the strategy (§7.0).
    #[serde(default)]
    pub execution_backend: ExecutionBackend,
    /// The sha256 of the `.py` source — the content address of the strategy.
    #[serde(default)]
    pub code_sha256: Option<String>,
    /// The path of the `.py` source — the carrier (§7.0).
    #[serde(default)]
    pub code_path: Option<std::path::PathBuf>,
    /// The columns the strategy needs (§7.0 `REQUIRED_FEATURES`).
    #[serde(default)]
    pub required_features: BTreeSet<String>,
    /// The **entry signals** the strategy references (§7.1).
    ///
    /// ★ 与策略自身的条件是 **AND**（命中全部声明的入场信号才算入场）。
    ///   信号的表达式在 Rust 侧编译与求值 —— 策略不自己实现信号逻辑。
    #[serde(default)]
    pub entry_signals: Vec<String>,
    /// The **exit signals** the strategy references (§7.1) —— 与策略自身
    /// 的出场条件是 **OR**（任一命中就算出场）。
    #[serde(default)]
    pub exit_signals: Vec<String>,
}

impl StrategyDefinition {
    /// The default value of every declared parameter.
    pub fn default_params(&self) -> Params {
        self.params
            .iter()
            .map(|p| (p.id.clone(), p.default_value()))
            .collect()
    }

    /// Factors referenced by the entry tree, the exit tree and the scoring
    /// table — the full set the engine has to materialize.
    pub fn referenced_factors(&self) -> Vec<(String, Params)> {
        let mut out = Vec::new();
        if let Some(entry) = &self.entry {
            entry.collect_factors(&mut out);
        }
        if let Some(exit) = &self.exit {
            exit.collect_factors(&mut out);
        }
        for id in self.scoring.keys() {
            out.push((id.clone(), Params::new()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn params_list_is_normalized() {
        let specs = normalize_params(&json!([
            {"id": "period", "label": "周期", "type": "int", "default": 20, "min": 5, "max": 250}
        ]));
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "period");
        assert_eq!(specs[0].r#type, ParamType::Int);
        assert_eq!(specs[0].default_value(), json!(20));
    }

    #[test]
    fn params_map_is_normalized_into_a_list() {
        let specs = normalize_params(&json!({
            "period": {"label": "周期", "type": "int", "default": 20}
        }));
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "period");
        assert_eq!(specs[0].label, "周期");
    }

    #[test]
    fn unknown_params_shape_degrades_to_empty() {
        assert!(normalize_params(&json!("nonsense")).is_empty());
        assert!(normalize_params(&json!(42)).is_empty());
        assert!(normalize_params(&Value::Null).is_empty());
    }

    #[test]
    fn basic_filter_merge_prefers_the_overlay() {
        let base = BasicFilter {
            price_min: Some(3.0),
            price_max: Some(300.0),
            exclude_st: Some(true),
            ..Default::default()
        };
        let over = BasicFilter {
            price_min: Some(5.0),
            ..Default::default()
        };
        let merged = base.merge(&over);
        assert_eq!(merged.price_min, Some(5.0));
        assert_eq!(merged.price_max, Some(300.0));
        assert_eq!(merged.exclude_st, Some(true));
    }

    #[test]
    fn condition_tree_collects_every_factor() {
        let tree: StrategyCondition = serde_json::from_value(json!({
            "kind": "and",
            "children": [
                {"kind": "leaf", "factor": "rsi14", "op": "lt", "value": 30},
                {"kind": "cross", "factor": "macd_diff", "other": "macd_dea", "direction": "above"}
            ]
        }))
        .expect("tree parses");
        let mut refs = Vec::new();
        tree.collect_factors(&mut refs);
        let ids: Vec<&str> = refs.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["rsi14", "macd_diff", "macd_dea"]);
    }
}
