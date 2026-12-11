//! Strategy registry — strategies are files on disk, grouped by source.
//!
//! The registry is rebuilt from disk at boot and can be reloaded on
//! demand. A file that fails to load is reported as a load error and never
//! takes the other strategies down with it.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::factors;
use super::loader;
use super::types::{
    normalize_params, BasicFilter, ParamSpec, ScoreDirection, StrategyCondition,
    StrategyDefinition, StrategySource,
};

/// The source directories scanned by the registry.
pub const SOURCE_DIRS: [StrategySource; 4] = [
    StrategySource::Builtin,
    StrategySource::Custom,
    StrategySource::Ai,
    StrategySource::Composite,
];

/// A strategy that passed validation, together with where it came from.
#[derive(Debug, Clone)]
pub struct RegisteredStrategy {
    pub def: StrategyDefinition,
    pub source: StrategySource,
    pub path: PathBuf,
}

/// A file that could not be loaded.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LoadError {
    /// Path of the offending file, relative to the strategy root.
    pub file: String,
    /// Why the file was rejected.
    pub error: String,
}

/// The set of strategies currently known to the engine.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    pub strategies: BTreeMap<String, RegisteredStrategy>,
    pub load_errors: Vec<LoadError>,
}

impl Registry {
    /// Scan the strategy root and build a registry.
    ///
    /// Files that fail to load end up in `load_errors`; the remaining
    /// strategies are still registered.
    pub fn load(root: &Path) -> Registry {
        let mut registry = Registry::default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut duplicates: HashSet<String> = HashSet::new();

        for source in SOURCE_DIRS {
            let dir = root.join(source.as_str());
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .map(|e| e == "json" || e == "py")
                        .unwrap_or(false)
                })
                .collect();
            files.sort();

            for path in files {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();
                let loaded = if path.extension().map(|e| e == "py").unwrap_or(false) {
                    read_python_definition(&path, source)
                } else {
                    read_definition(&path)
                };
                match loaded {
                    Ok(def) => {
                        if !seen.insert(def.id.clone()) {
                            duplicates.insert(def.id.clone());
                            registry.load_errors.push(LoadError {
                                file: rel,
                                error: format!("策略 id `{}` 重复", def.id),
                            });
                            continue;
                        }
                        registry.strategies.insert(
                            def.id.clone(),
                            RegisteredStrategy {
                                def,
                                source,
                                path: path.clone(),
                            },
                        );
                    }
                    Err(error) => registry.load_errors.push(LoadError { file: rel, error }),
                }
            }
        }

        // Every file that claimed a duplicated id has to go — the id stays
        // unregistered so the operator has to resolve the clash.
        for id in &duplicates {
            let conflicting: Vec<String> = registry
                .load_errors
                .iter()
                .filter(|e| e.error.contains(id))
                .map(|e| e.file.clone())
                .collect();
            registry.strategies.remove(id);
            registry.load_errors.push(LoadError {
                file: conflicting.join(", "),
                error: format!("策略 id `{}` 在多个文件中重复，已全部拒绝注册", id),
            });
        }

        registry
    }

    /// Rebuild the registry. On any load error the previous registry is
    /// kept and the errors are returned to the caller.
    pub fn reload(root: &Path) -> Result<Registry, Vec<LoadError>> {
        let next = Registry::load(root);
        if next.load_errors.is_empty() {
            Ok(next)
        } else {
            Err(next.load_errors)
        }
    }

    pub fn get(&self, id: &str) -> Option<&RegisteredStrategy> {
        self.strategies.get(id)
    }

    /// Add the strategies of another registry — the file registry and the
    /// database-backed ones are merged into one lookup space.
    pub fn extend(&mut self, other: impl IntoIterator<Item = RegisteredStrategy>) {
        for strategy in other {
            self.strategies.insert(strategy.def.id.clone(), strategy);
        }
    }

    /// Strategies matching an asset type / timeframe filter.
    pub fn list(
        &self,
        asset_type: Option<&str>,
        timeframe: Option<&str>,
        include_research: bool,
    ) -> Vec<&RegisteredStrategy> {
        self.strategies
            .values()
            .filter(|s| include_research || !s.def.research_only)
            .filter(|s| match asset_type {
                Some(at) => s.def.asset_types.iter().any(|a| a == at),
                None => true,
            })
            .filter(|s| match timeframe {
                Some(tf) => s.def.timeframes.iter().any(|t| t == tf),
                None => true,
            })
            .collect()
    }
}

/// Read and validate one strategy document.
pub fn read_definition(path: &Path) -> Result<StrategyDefinition, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取失败: {e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("JSON 解析失败: {e}"))?;
    parse_document(&value)
}

/// Read and validate one `.py` strategy file.
///
/// The carrier is a **`.py` file** (§7.0) — the Rust side reads the module
/// level declaration (the first of the two AST gates) and refuses anything
/// it cannot understand. A `.py` file has **no** legacy condition tree:
/// the entry / exit masks come from the Python sidecar (§7.9).
pub fn read_python_definition(
    path: &Path,
    source: StrategySource,
) -> Result<StrategyDefinition, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取失败: {e}"))?;
    let slug = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    match loader::analyze(&text, &slug, source) {
        Ok(analysis) => {
            let mut def = analysis.strategy.def;
            // The carrier's path — the engine reads the source back when it
            // asks the Python runtime for the entry mask.
            def.code_path = Some(path.to_path_buf());
            Ok(def)
        }
        Err(problems) => Err(loader::problems_text(&problems)),
    }
}

/// Parse and validate a strategy document.
pub fn parse_document(value: &Value) -> Result<StrategyDefinition, String> {
    let raw: RawDocument =
        serde_json::from_value(value.clone()).map_err(|e| format!("结构不合法: {e}"))?;
    let params: Vec<ParamSpec> = raw
        .params
        .as_ref()
        .map(normalize_params)
        .unwrap_or_default();

    let mut asset_types: Vec<String> = Vec::new();
    for at in &raw.asset_types {
        let at = at.trim();
        if at.is_empty() {
            return Err("asset_types 不能包含空字符串".to_string());
        }
        if !asset_types.iter().any(|x| x == at) {
            asset_types.push(at.to_string());
        }
    }
    if asset_types.is_empty() {
        return Err("asset_types 不能为空".to_string());
    }

    let mut timeframes: Vec<String> = Vec::new();
    for tf in &raw.timeframes {
        let tf = tf.trim();
        if tf.is_empty() {
            return Err("timeframes 不能包含空字符串".to_string());
        }
        if !timeframes.iter().any(|x| x == tf) {
            timeframes.push(tf.to_string());
        }
    }
    if timeframes.is_empty() {
        return Err("timeframes 不能为空".to_string());
    }

    let id = raw.id.trim().to_string();
    if id.is_empty() {
        return Err("id 不能为空".to_string());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err("id 只能包含小写字母、数字、下划线和连字符".to_string());
    }
    if raw.name.trim().is_empty() {
        return Err("name 不能为空".to_string());
    }

    for (factor, weight) in &raw.scoring {
        if !weight.is_finite() {
            return Err(format!("评分权重 `{factor}` 必须是有限数"));
        }
        if *weight < 0.0 {
            return Err(format!("评分权重 `{factor}` 不能为负"));
        }
        if !factors::is_known(factor) {
            return Err(format!("未知因子 `{factor}`"));
        }
    }
    for factor in raw.scoring_directions.keys() {
        if !raw.scoring.contains_key(factor) {
            return Err(format!("评分方向引用了不存在的因子 `{factor}`"));
        }
    }

    validate_condition(raw.entry.as_ref(), "entry")?;
    validate_condition(raw.exit.as_ref(), "exit")?;
    validate_filter(&raw.basic_filter)?;

    Ok(StrategyDefinition {
        id,
        name: raw.name.trim().to_string(),
        description: raw.description,
        asset_types,
        timeframes,
        tags: raw
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        category: raw.category.unwrap_or_default(),
        research_only: raw.research_only,
        params,
        basic_filter: raw.basic_filter,
        entry: raw.entry,
        exit: raw.exit,
        stop_loss: raw.stop_loss,
        take_profit: None,
        max_hold_days: raw.max_hold_days,
        lookback_days: raw.lookback_days,
        scoring: raw.scoring,
        scoring_directions: raw.scoring_directions,
        execution_backend: super::types::ExecutionBackend::default_backend(),
        code_sha256: None,
        code_path: None,
        required_features: std::collections::BTreeSet::new(),
        // JSON 载体没有信号声明 —— 信号引用是 `.py` 契约的一部分（§7.0）。
        entry_signals: Vec::new(),
        exit_signals: Vec::new(),
    })
}

fn validate_condition(cond: Option<&StrategyCondition>, field: &str) -> Result<(), String> {
    let Some(cond) = cond else { return Ok(()) };
    let mut refs = Vec::new();
    cond.collect_factors(&mut refs);
    for (factor, _) in refs {
        if !factors::is_known(&factor) {
            return Err(format!("{field} 引用了未知因子 `{factor}`"));
        }
    }
    Ok(())
}

fn validate_filter(filter: &BasicFilter) -> Result<(), String> {
    if let (Some(min), Some(max)) = (filter.price_min, filter.price_max) {
        if min > max {
            return Err("basic_filter 价格下限不能大于上限".to_string());
        }
    }
    if let (Some(min), Some(max)) = (filter.amount_min, filter.amount_max) {
        if min > max {
            return Err("basic_filter 成交额下限不能大于上限".to_string());
        }
    }
    if let (Some(min), Some(max)) = (filter.market_cap_min, filter.market_cap_max) {
        if min > max {
            return Err("basic_filter 市值下限不能大于上限".to_string());
        }
    }
    Ok(())
}

/// The number of bars a strategy needs before it can be evaluated.
pub fn required_history_bars(def: &StrategyDefinition, params: &super::types::Params) -> usize {
    let mut bars = def.lookback_days.unwrap_or(0);
    if let Some(v) = params.get("lookback_days").and_then(|v| v.as_u64()) {
        bars = bars.max(v as usize);
    }
    // The parameter references inside the conditions are resolved first —
    // a factor whose period comes from a parameter needs more history
    // when the user raises it.
    let effective_entry = def
        .entry
        .as_ref()
        .map(|c| super::types::substitute_params(c, params));
    let effective_exit = def
        .exit
        .as_ref()
        .map(|c| super::types::substitute_params(c, params));
    let mut refs = Vec::new();
    if let Some(entry) = effective_entry.as_ref() {
        entry.collect_factors(&mut refs);
    }
    if let Some(exit) = effective_exit.as_ref() {
        exit.collect_factors(&mut refs);
    }
    for id in def.scoring.keys() {
        refs.push((id.clone(), super::types::Params::new()));
    }
    for (factor, factor_params) in refs {
        if let Some(w) = factors::warmup(&factor, &factor_params) {
            bars = bars.max(w);
        }
    }
    bars
}

#[derive(Debug, Deserialize)]
struct RawDocument {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    asset_types: Vec<String>,
    #[serde(default)]
    timeframes: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    category: Option<super::types::StrategyCategory>,
    #[serde(default)]
    research_only: bool,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    basic_filter: BasicFilter,
    #[serde(default)]
    entry: Option<StrategyCondition>,
    #[serde(default)]
    exit: Option<StrategyCondition>,
    #[serde(default)]
    stop_loss: Option<f64>,
    #[serde(default)]
    max_hold_days: Option<i64>,
    #[serde(default)]
    lookback_days: Option<usize>,
    #[serde(default)]
    scoring: BTreeMap<String, f64>,
    #[serde(default)]
    scoring_directions: BTreeMap<String, ScoreDirection>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("sp_strategy_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("builtin")).unwrap();
        fs::create_dir_all(root.join("custom")).unwrap();
        root
    }

    fn write(root: &Path, dir: &str, name: &str, body: Value) {
        fs::write(
            root.join(dir).join(name),
            serde_json::to_string_pretty(&body).unwrap(),
        )
        .unwrap();
    }

    fn sample(id: &str) -> Value {
        json!({
            "id": id,
            "name": "测试策略",
            "asset_types": ["stock"],
            "timeframes": ["1d"],
            "params": [{"id": "period", "label": "周期", "type": "int", "default": 20}],
            "entry": {"kind": "leaf", "factor": "rsi14", "op": "lt", "value": 30},
            "scoring": {"rsi14": 1.0},
            "scoring_directions": {"rsi14": "low"}
        })
    }

    /// The built-in strategies are **.py files** now (方案 §7.0) — each one
    /// must declare the expression backend, an entry point and the columns
    /// it needs.
    #[test]
    fn the_builtin_python_strategies_declare_the_contract() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/strategies");
        let registry = Registry::load(&root);
        assert!(
            registry.load_errors.is_empty(),
            "built-in .py strategies must load cleanly: {:?}",
            registry.load_errors
        );
        // ★ 只数**内置**的：custom/ ai/ composite/ 里放的是用户自己的
        //   策略（方案 §7.6 的落盘位置），它们的出现或消失都不该让这条
        //   用例红 —— 「内置策略有没有声明全」和「用户目录里有什么」是两件事。
        let builtins: Vec<_> = registry
            .strategies
            .iter()
            .filter(|(_, strategy)| strategy.source == StrategySource::Builtin)
            .collect();
        assert_eq!(builtins.len(), 8, "the built-in strategies are eight");
        for (id, strategy) in builtins {
            let def = &strategy.def;
            assert_eq!(
                def.execution_backend,
                crate::services::strategy::types::ExecutionBackend::PolarsExpr,
                "{id} must use the expression backend"
            );
            assert!(
                def.code_sha256.is_some(),
                "{id} must carry the sha256 of its source"
            );
            assert!(
                def.code_path.is_some(),
                "{id} must carry the path of its carrier"
            );
            assert!(
                !def.required_features.is_empty(),
                "{id} must declare the columns it needs"
            );
            assert!(
                !def.params.is_empty() || !def.scoring.is_empty(),
                "{id} must declare either parameters or a scoring table"
            );
        }
    }

    #[test]
    fn valid_document_parses() {
        let def = parse_document(&sample("abc")).expect("parses");
        assert_eq!(def.id, "abc");
        assert_eq!(def.params.len(), 1);
        assert_eq!(
            def.scoring_directions.get("rsi14").copied(),
            Some(ScoreDirection::Low)
        );
    }

    #[test]
    fn unknown_factor_is_rejected() {
        let mut doc = sample("abc");
        doc["entry"] = json!({"kind": "leaf", "factor": "nope", "op": "lt", "value": 1});
        let err = parse_document(&doc).unwrap_err();
        assert!(err.contains("nope"));
    }

    #[test]
    fn negative_weight_is_rejected() {
        let mut doc = sample("abc");
        doc["scoring"] = json!({"rsi14": -1.0});
        assert!(parse_document(&doc).is_err());
    }

    #[test]
    fn missing_asset_types_is_rejected() {
        let mut doc = sample("abc");
        doc["asset_types"] = json!([]);
        assert!(parse_document(&doc).is_err());
    }

    #[test]
    fn broken_file_does_not_hide_the_others() {
        let root = temp_root("broken");
        write(&root, "builtin", "good.json", sample("good"));
        fs::write(root.join("builtin").join("bad.json"), "{ not json").unwrap();
        let registry = Registry::load(&root);
        assert_eq!(registry.strategies.len(), 1);
        assert!(registry.strategies.contains_key("good"));
        assert_eq!(registry.load_errors.len(), 1);
    }

    #[test]
    fn duplicated_ids_are_dropped_entirely() {
        let root = temp_root("dup");
        write(&root, "builtin", "a.json", sample("same"));
        write(&root, "custom", "b.json", sample("same"));
        let registry = Registry::load(&root);
        assert!(!registry.strategies.contains_key("same"));
        assert!(registry.load_errors.len() >= 2);
    }

    #[test]
    fn reload_keeps_the_previous_registry_on_error() {
        let root = temp_root("reload");
        write(&root, "builtin", "good.json", sample("good"));
        let ok = Registry::reload(&root).expect("clean load");
        assert_eq!(ok.strategies.len(), 1);

        fs::write(root.join("builtin").join("bad.json"), "{").unwrap();
        let err = Registry::reload(&root).expect_err("load error");
        assert!(!err.is_empty());
    }

    #[test]
    fn required_history_covers_the_warmest_factor() {
        let def = parse_document(&sample("abc")).unwrap();
        let bars = required_history_bars(&def, &Default::default());
        assert!(bars >= 15);
    }

    #[test]
    fn the_builtin_documents_load_cleanly() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/strategies");
        let registry = Registry::load(&root);
        assert!(
            registry.load_errors.is_empty(),
            "built-in documents must load: {:?}",
            registry.load_errors
        );
        assert!(registry.strategies.len() >= 5);
        assert!(registry.strategies.contains_key("breakout_ma20"));
    }
}
