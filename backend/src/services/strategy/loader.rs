//! The strategy carrier is a **`py` file** — one file, one strategy
//! (方案 §7.0 / §7.8).
//!
//! This module is the **first of the two AST gates** (§7.9.4): it reads the
//! module-level declaration out of the source, checks the backend ↔ entry
//! point contract, and refuses the obvious escapes. The **second** gate is
//! the Python sidecar, which owns a real `ast` module and re-checks
//! everything with `ast.literal_eval` plus an import/call whitelist.
//!
//! The declaration contract (§7.0) — these module-level names are the
//! **only** thing Rust reads:
//!
//! | name | meaning |
//! | :--- | :--- |
//! | `META` | the metadata dict (id / name / description / tags / asset_types / …) |
//! | `EXECUTION_BACKEND` | which entry point the file declares |
//! | `filter` / `filter_exit` / `filter_history` | the entry points |
//! | `BASIC_FILTER` | overrides `META.basic_filter` |
//! | `ENTRY_SIGNALS` / `EXIT_SIGNALS` | the referenced signal ids |
//! | `STOP_LOSS` / `TAKE_PROFIT` / `MAX_HOLD_DAYS` / `LOOKBACK_DAYS` | risk & warm-up |
//! | `REQUIRED_FEATURES` | the columns the strategy needs |
//!
//! Anything else in the file is the strategy's business — Rust does not
//! interpret it, the sidecar does.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::pyparse::{self, PyModule};
use super::types::{
    normalize_params, BasicFilter, ExecutionBackend, ParamSpec, ScoreDirection, StrategyCategory,
    StrategyDefinition, StrategySource,
};

/// One problem of the static check —— the message **plus the line** it
/// belongs to（方案 §11.3：「静态校验……错误带**行号**，点击跳到出错行」）。
///
/// ★ 行号是**可选**的：有些问题是关于整个文件的（「缺少 META 声明」），
///   有些是关于某一行声明的（「META.id 必须与文件名一致」→ META 那一行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategyProblem {
    /// The human-readable message.
    pub message: String,
    /// The 1-based line —— `None` when the problem is about the file.
    pub line: Option<usize>,
}

impl StrategyProblem {
    /// A problem with no known line.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            line: None,
        }
    }

    /// A problem on a given line (`None` is allowed).
    pub fn at(line: Option<usize>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            line,
        }
    }
}

impl std::fmt::Display for StrategyProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The problems as one line of text —— the API's error message.
///
/// ★ 消息**不带行号**（行号是结构化字段）—— 错误文案与行号分开，
///   前端才能拿行号去跳转。
pub fn problems_text(problems: &[StrategyProblem]) -> String {
    problems
        .iter()
        .map(|problem| problem.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The declaration contract (§7.0) —— the module-level names a carrier
/// may declare, with what each one means.
///
/// ★ **单一事实源**：前端的「契约常量表」（方案 §11.1 的
///   `ExpressionHelp`）吃的就是这一份 —— 两份清单漂移一次，人写出来的
///   代码就会被闸门拒掉（§7.6 的同款纪律）。
pub const CONTRACT_CONSTANTS: &[(&str, &str)] = &[
    (
        "META",
        "元数据（id / name / tags / asset_types / params / basic_filter / scoring）",
    ),
    (
        "EXECUTION_BACKEND",
        "求值后端：polars_expr（默认）/ python_history_legacy",
    ),
    ("filter", "入场掩码（返回 pl.Expr）"),
    ("filter_exit", "出场掩码（可选）"),
    ("REQUIRED_FEATURES", "策略需要的列（由 Rust 侧物化下发）"),
    ("BASIC_FILTER", "覆盖 META.basic_filter"),
    ("STOP_LOSS", "止损比例"),
    ("TAKE_PROFIT", "止盈比例"),
    ("MAX_HOLD_DAYS", "最长持有交易日"),
    ("LOOKBACK_DAYS", "预热天数"),
    ("ENTRY_SIGNALS", "引用的信号 id（入场）"),
    ("EXIT_SIGNALS", "引用的信号 id（出场）"),
];

/// Which entry point a backend must declare (§7.0).
pub const ENTRY_FILTER: &str = "filter";
pub const ENTRY_FILTER_EXIT: &str = "filter_exit";
pub const ENTRY_FILTER_HISTORY: &str = "filter_history";
pub const ENTRY_FILTER_MINUTE: &str = "filter_minute_history";

/// The modules a strategy file may import.
const ALLOWED_IMPORTS: &[&str] = &["polars"];

/// The AST policy in the shape the AI prompt needs it (§7.6).
///
/// ★ **单一事实源**：提示词里的白名单必须与闸门用的白名单是**同一份**
///   —— 两份清单漂移一次，AI 就会生成一份「看起来合规但被闸门拒掉」的
///   代码，用户只能看到一句「校验失败」，完全猜不到哪里错了。
#[derive(Debug, Clone, serde::Serialize)]
pub struct PolicySummary {
    /// The modules a strategy may import.
    pub allowed_imports: Vec<String>,
    /// The modules a strategy may not touch.
    pub forbidden_modules: Vec<String>,
    /// The callables a strategy may not use.
    pub forbidden_calls: Vec<String>,
}

/// The AST policy as the AI prompt sees it.
pub fn policy_summary() -> PolicySummary {
    PolicySummary {
        allowed_imports: ALLOWED_IMPORTS.iter().map(|s| s.to_string()).collect(),
        forbidden_modules: FORBIDDEN_MODULES.iter().map(|s| s.to_string()).collect(),
        forbidden_calls: FORBIDDEN_CALLS.iter().map(|s| s.to_string()).collect(),
    }
}

/// The callables a strategy file must not use — they are the usual escape
/// hatches out of the sandbox.
const FORBIDDEN_CALLS: &[&str] = &[
    "eval",
    "exec",
    "compile",
    "open",
    "input",
    "__import__",
    "globals",
    "locals",
    "vars",
    "getattr",
    "setattr",
    "delattr",
    "breakpoint",
    "exit",
    "quit",
    "help",
    "memoryview",
    "reload",
];

/// The modules a strategy file must not touch.
const FORBIDDEN_MODULES: &[&str] = &[
    "os",
    "sys",
    "subprocess",
    "socket",
    "shutil",
    "pathlib",
    "pickle",
    "importlib",
    "ctypes",
    "signal",
    "threading",
    "multiprocessing",
    "tempfile",
    "requests",
    "urllib",
    "http",
    "ftplib",
    "smtplib",
    "builtins",
    "marshal",
    "base64",
    "codecs",
    "pty",
    "glob",
    "platform",
    "resource",
    "secrets",
    "uuid",
    "webbrowser",
    "asyncio",
    "inspect",
    "traceback",
];

/// The analysis of one `py` file.
#[derive(Debug, Clone)]
pub struct PyStrategy {
    /// The file stem — the strategy id.
    pub slug: String,
    /// Which directory the file came from.
    pub source: StrategySource,
    /// The declared backend.
    pub backend: ExecutionBackend,
    /// The metadata — the same shape as the legacy JSON document.
    pub def: StrategyDefinition,
    /// The entry points the file declares.
    pub entry_points: Vec<String>,
    /// Whether the file declares the optional exit entry point.
    pub has_exit_entry: bool,
    /// The columns the strategy needs — the declared set plus the columns
    /// derived from the `pl.col("…")` references.
    pub required_features: BTreeSet<String>,
    /// The sha256 of the source — the content address of the strategy.
    pub code_sha256: String,
    /// The raw source.
    pub code: String,
    /// The signal ids the strategy references.
    pub entry_signals: Vec<String>,
    pub exit_signals: Vec<String>,
}

/// The result of the analysis — the strategy plus what the gate noticed.
#[derive(Debug, Clone)]
pub struct PyAnalysis {
    pub strategy: PyStrategy,
    /// Non-fatal remarks (e.g. a column used but not declared).
    pub warnings: Vec<String>,
}

/// Parse and validate a `py` strategy file.
///
/// Returns **every** problem it found, not just the first — the editor
/// shows them all at once.
pub fn analyze(
    source: &str,
    slug: &str,
    source_dir: StrategySource,
) -> Result<PyAnalysis, Vec<StrategyProblem>> {
    analyze_with(source, Some(slug), source_dir)
}

/// Analyze a source that is **not** bound to a file name.
///
/// The dry run takes an editor's buffer -- there is no file yet, so the id
/// comes from META alone.
pub fn analyze_detached(
    source: &str,
    source_dir: StrategySource,
) -> Result<PyAnalysis, Vec<StrategyProblem>> {
    analyze_with(source, None, source_dir)
}

/// The shared implementation.
fn analyze_with(
    source: &str,
    slug: Option<&str>,
    source_dir: StrategySource,
) -> Result<PyAnalysis, Vec<StrategyProblem>> {
    let mut problems: Vec<StrategyProblem> = Vec::new();

    let module = match PyModule::parse(source) {
        Ok(module) => module,
        Err(err) => return Err(vec![StrategyProblem::new(format!("语法错误：{err}"))]),
    };

    // ★ 几处关键声明的行号 —— 错误要能**指到那一行**（§11.3）。
    let meta_line = module.declaration_line("META");
    let backend_line = module.declaration_line("EXECUTION_BACKEND");

    let constants = module.constants();
    let functions = module.functions();

    // --- the safety gate ----------------------------------------------------
    problems.extend(safety_problems(&module));

    // --- META ---------------------------------------------------------------
    let Some(meta) = constants.get("META") else {
        problems.push(StrategyProblem::new("缺少 META 声明（模块级常量）"));
        return Err(problems);
    };
    let Some(meta_obj) = meta.as_object() else {
        problems.push(StrategyProblem::at(meta_line, "META 必须是纯字面量 dict"));
        return Err(problems);
    };

    let id = meta_obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if id.is_empty() {
        problems.push(StrategyProblem::at(meta_line, "META.id 不能为空"));
    } else if let Some(slug) = slug {
        if id != slug {
            problems.push(StrategyProblem::at(
                meta_line,
                format!("META.id ({id}) 必须与文件名 ({slug}) 一致"),
            ));
        }
    }
    let name = meta_obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() {
        problems.push(StrategyProblem::at(meta_line, "META.name 不能为空"));
    }

    // --- the backend and its entry point ------------------------------------
    let backend = match constants.get("EXECUTION_BACKEND") {
        Some(Value::String(raw)) => match ExecutionBackend::parse(raw) {
            Some(backend) => backend,
            None => {
                problems.push(StrategyProblem::at(
                    backend_line,
                    format!("未知的 EXECUTION_BACKEND：{raw}"),
                ));
                ExecutionBackend::PolarsExpr
            }
        },
        Some(other) => {
            problems.push(StrategyProblem::at(
                backend_line,
                format!("EXECUTION_BACKEND 必须是字符串字面量，实际是 {other}"),
            ));
            ExecutionBackend::PolarsExpr
        }
        None => {
            // The default follows TSP: a file with filter_history is the
            // legacy backend, everything else is the expression backend.
            if functions.contains_key(ENTRY_FILTER_HISTORY) {
                ExecutionBackend::PythonHistoryLegacy
            } else {
                ExecutionBackend::PolarsExpr
            }
        }
    };

    // The **primary** entry points — exactly one of them, per the backend.
    let declared: Vec<String> = [ENTRY_FILTER, ENTRY_FILTER_HISTORY, ENTRY_FILTER_MINUTE]
        .iter()
        .filter(|name| functions.contains_key(**name))
        .map(|name| name.to_string())
        .collect();
    // `filter_exit` is an **optional companion** (§7.0) — it does not count
    // as a second entry point.
    let has_exit = functions.contains_key(ENTRY_FILTER_EXIT);

    match backend.required_entry_point() {
        Some(required) => {
            if !declared.iter().any(|d| d == required) {
                problems.push(StrategyProblem::at(
                    module.declaration_line(required),
                    format!(
                        "EXECUTION_BACKEND = {} 必须声明入口函数 {required}()",
                        backend.as_str()
                    ),
                ));
            }
            // Exactly one primary entry point — a file that declares both
            // filter and filter_history has no single source of truth.
            if declared.len() > 1 {
                problems.push(StrategyProblem::at(
                    module.declaration_line(ENTRY_FILTER),
                    format!("只能声明一个入口函数，实际声明了 {}", declared.join(", ")),
                ));
            }
        }
        None => {
            if !declared.is_empty() || has_exit {
                problems.push(StrategyProblem::at(
                    backend_line,
                    format!(
                        "EXECUTION_BACKEND = {} 不得声明入口函数，实际声明了 {}",
                        backend.as_str(),
                        declared.join(", ")
                    ),
                ));
            }
        }
    }
    if !backend.is_supported() {
        problems.push(StrategyProblem::at(
            backend_line,
            format!("EXECUTION_BACKEND = {} 本期不支持", backend.as_str()),
        ));
    }

    // --- the metadata → the legacy definition shape --------------------------
    let asset_types = string_list(meta_obj.get("asset_types"));
    if asset_types.is_empty() {
        problems.push(StrategyProblem::at(meta_line, "META.asset_types 不能为空"));
    }
    let timeframes = string_list(meta_obj.get("timeframes"));
    if timeframes.is_empty() {
        problems.push(StrategyProblem::at(meta_line, "META.timeframes 不能为空"));
    }
    if timeframes.iter().any(|t| t == "1m") && backend != ExecutionBackend::MinuteFilter {
        problems.push(StrategyProblem::at(
            meta_line,
            "timeframes 含 1m 时 EXECUTION_BACKEND 必须是 minute_filter",
        ));
    }

    let params: Vec<ParamSpec> = meta_obj
        .get("params")
        .map(normalize_params)
        .unwrap_or_default();

    let mut scoring: BTreeMap<String, f64> = BTreeMap::new();
    if let Some(table) = meta_obj.get("scoring").and_then(|v| v.as_object()) {
        for (factor, weight) in table {
            let Some(weight) = weight.as_f64() else {
                problems.push(StrategyProblem::at(
                    meta_line,
                    format!("评分权重 {factor} 必须是数字"),
                ));
                continue;
            };
            if !weight.is_finite() || weight < 0.0 {
                problems.push(StrategyProblem::at(
                    meta_line,
                    format!("评分权重 {factor} 必须是有限的非负数"),
                ));
                continue;
            }
            scoring.insert(factor.clone(), weight);
        }
    }
    let mut scoring_directions: BTreeMap<String, ScoreDirection> = BTreeMap::new();
    if let Some(table) = meta_obj
        .get("scoring_directions")
        .and_then(|v| v.as_object())
    {
        for (factor, direction) in table {
            if !scoring.contains_key(factor) {
                problems.push(StrategyProblem::at(
                    meta_line,
                    format!("评分方向引用了不存在的因子 {factor}"),
                ));
                continue;
            }
            let direction = match direction.as_str() {
                Some("high") => ScoreDirection::High,
                Some("low") => ScoreDirection::Low,
                _ => {
                    problems.push(StrategyProblem::at(
                        meta_line,
                        format!("因子 {factor} 的评分方向必须是 high 或 low"),
                    ));
                    continue;
                }
            };
            scoring_directions.insert(factor.clone(), direction);
        }
    }

    let mut basic_filter = meta_obj
        .get("basic_filter")
        .map(parse_basic_filter)
        .unwrap_or_default();
    if let Some(overrides) = constants.get("BASIC_FILTER") {
        basic_filter = basic_filter.merge(&parse_basic_filter(overrides));
    }

    // --- the risk & warm-up constants ---------------------------------------
    let stop_loss = number_constant(&constants, "STOP_LOSS");
    let take_profit = number_constant(&constants, "TAKE_PROFIT");
    let max_hold_days = integer_constant(&constants, "MAX_HOLD_DAYS");
    let lookback_days = integer_constant(&constants, "LOOKBACK_DAYS").map(|v| v.max(0) as usize);
    let entry_signals = string_list(constants.get("ENTRY_SIGNALS"));
    let exit_signals = string_list(constants.get("EXIT_SIGNALS"));

    // --- the column dependencies --------------------------------------------
    let mut required_features: BTreeSet<String> = constants
        .get("REQUIRED_FEATURES")
        .map(|v| string_list(Some(v)).into_iter().collect())
        .unwrap_or_default();
    let derived = module.columns();
    for column in &derived {
        if !required_features.contains(column) {
            required_features.insert(column.clone());
        }
    }

    if !problems.is_empty() {
        return Err(problems);
    }

    let def = StrategyDefinition {
        id: id.clone(),
        name,
        description: meta_obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        asset_types,
        timeframes,
        tags: string_list(meta_obj.get("tags")),
        category: meta_obj
            .get("category")
            .and_then(|v| v.as_str())
            .map(StrategyCategory::parse)
            .unwrap_or_default(),
        research_only: meta_obj
            .get("research_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        params,
        basic_filter,
        entry: None,
        exit: None,
        stop_loss,
        take_profit,
        max_hold_days,
        lookback_days,
        scoring,
        scoring_directions,
        execution_backend: backend,
        code_sha256: Some(sha256_hex(source)),
        code_path: None,
        required_features: required_features.clone(),
        entry_signals: entry_signals.clone(),
        exit_signals: exit_signals.clone(),
    };

    Ok(PyAnalysis {
        strategy: PyStrategy {
            slug: slug.unwrap_or(&id).to_string(),
            source: source_dir,
            backend,
            def,
            entry_points: declared,
            has_exit_entry: has_exit,
            required_features,
            code_sha256: sha256_hex(source),
            code: source.to_string(),
            entry_signals,
            exit_signals,
        },
        warnings: Vec::new(),
    })
}

/// The safety gate — the first of the two AST checks (§7.9.4).
fn safety_problems(module: &PyModule) -> Vec<StrategyProblem> {
    let mut problems = Vec::new();

    for import in module.imports() {
        let line = Some(import.line);
        if import.from_form {
            problems.push(StrategyProblem::at(
                line,
                format!("不允许 from 形式导入（{}）", import.module),
            ));
            continue;
        }
        if !ALLOWED_IMPORTS.contains(&import.module.as_str()) {
            problems.push(StrategyProblem::at(
                line,
                format!(
                    "不允许导入 {}（只允许 {}）",
                    import.module,
                    ALLOWED_IMPORTS.join(" / ")
                ),
            ));
        }
        if FORBIDDEN_MODULES.contains(&import.module.as_str()) {
            problems.push(StrategyProblem::at(
                line,
                format!("不允许导入模块 {}", import.module),
            ));
        }
    }

    for name in module.called_names() {
        if FORBIDDEN_CALLS.contains(&name.as_str()) {
            problems.push(StrategyProblem::at(
                module.usage_line(&name),
                format!("不允许调用 {name}()"),
            ));
        }
    }

    for attribute in module.attributes() {
        let line = module.usage_line(&attribute);
        if attribute.starts_with("__") {
            problems.push(StrategyProblem::at(
                line,
                format!("不允许访问属性 {attribute}"),
            ));
        }
        if FORBIDDEN_MODULES.contains(&attribute.as_str()) {
            problems.push(StrategyProblem::at(line, format!("不允许访问 {attribute}")));
        }
    }

    for line in module.f_string_lines() {
        problems.push(StrategyProblem::at(
            Some(line),
            format!("第 {line} 行不允许使用 f-string"),
        ));
    }

    // while True — an unbounded loop would hang the sidecar.
    for line in &module.lines {
        let tokens = &line.tokens;
        if tokens.len() >= 2
            && tokens[0].kind == pyparse::TokKind::Keyword
            && tokens[0].text == "while"
            && tokens[1].kind == pyparse::TokKind::Keyword
            && tokens[1].text == "True"
        {
            problems.push(StrategyProblem::at(
                Some(line.line),
                format!("第 {} 行不允许 while True", line.line),
            ));
        }
    }

    problems
}

/// The sha256 of the source, lowercase hex.
pub fn sha256_hex(source: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The `META.basic_filter` dict → the engine's filter shape.
///
/// TSP writes `turnover_min` / `turnover_max`; this engine calls the same
/// thing `turnover_pct_min` / `turnover_pct_max` — both spellings are
/// accepted.
fn parse_basic_filter(raw: &Value) -> BasicFilter {
    let Some(obj) = raw.as_object() else {
        return BasicFilter::default();
    };
    let number = |key: &str| obj.get(key).and_then(|v| v.as_f64());
    BasicFilter {
        price_min: number("price_min"),
        price_max: number("price_max"),
        market_cap_min: number("market_cap_min"),
        market_cap_max: number("market_cap_max"),
        float_cap_min: number("float_cap_min"),
        amount_min: number("amount_min"),
        amount_max: number("amount_max"),
        turnover_pct_min: number("turnover_pct_min").or_else(|| number("turnover_min")),
        turnover_pct_max: number("turnover_pct_max").or_else(|| number("turnover_max")),
        exclude_st: obj.get("exclude_st").and_then(|v| v.as_bool()),
        boards: obj.get("boards").and_then(|v| v.as_array()).map(|list| {
            list.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        }),
    }
}

/// A string list from a JSON value — a bare string counts as a one-item list.
fn string_list(raw: Option<&Value>) -> Vec<String> {
    match raw {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(text)) => vec![text.trim().to_string()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn number_constant(constants: &BTreeMap<String, Value>, key: &str) -> Option<f64> {
    constants.get(key).and_then(|v| v.as_f64())
}

fn integer_constant(constants: &BTreeMap<String, Value>, key: &str) -> Option<i64> {
    constants.get(key).and_then(|v| v.as_i64())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = r#""""Demo strategy."""
import polars as pl

META: dict = {
    "id": "demo",
    "name": "演示策略",
    "description": "一个演示",
    "tags": ["测试"],
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {"id": "period", "label": "周期", "type": "int", "default": 20, "min": 5, "max": 250}
    ],
    "basic_filter": {"price_min": 3, "price_max": 300, "exclude_st": True},
    "scoring": {"momentum20": 0.6, "rsi14": 0.4},
    "scoring_directions": {"rsi14": "low"},
}

EXECUTION_BACKEND = "polars_expr"
STOP_LOSS = 0.08
MAX_HOLD_DAYS = 10
LOOKBACK_DAYS = 60
REQUIRED_FEATURES = {"close"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    period = int(params.get("period", 20))
    return pl.col("close") > pl.col("ma20")
"#;

    #[test]
    fn the_problems_carry_the_line_they_belong_to() {
        // ★ 错误要能**指到那一行**（方案 §11.3：点击跳到出错行）——
        //   没有行号的错误只能让人自己找。
        let broken = DEMO.replace(r#""id": "demo""#, r#""id": "other""#);
        let problems = analyze(&broken, "demo", StrategySource::Builtin)
            .expect_err("the id does not match the file name");
        let problem = problems
            .iter()
            .find(|p| p.message.contains("必须与文件名"))
            .expect("the id problem");
        // META 的声明行（demo 载体里 META 从第 4 行开始）。
        assert_eq!(problem.line, Some(4), "the problem must point at META");

        // A problem about the file as a whole has no line.
        let no_meta = DEMO.replace("META: dict = {", "OTHER: dict = {");
        let problems =
            analyze(&no_meta, "demo", StrategySource::Builtin).expect_err("META is missing");
        let problem = problems
            .iter()
            .find(|p| p.message.contains("缺少 META"))
            .expect("the missing META problem");
        assert_eq!(problem.line, None);
    }

    #[test]
    fn the_safety_gate_points_at_the_offending_line() {
        let bad = DEMO.replace(
            "import polars as pl",
            "import os
import polars as pl",
        );
        let problems =
            analyze(&bad, "demo", StrategySource::Builtin).expect_err("os is not allowed");
        let problem = problems
            .iter()
            .find(|p| p.message.contains("不允许导入 os"))
            .expect("the import problem");
        assert_eq!(problem.line, Some(2));
    }

    #[test]
    fn a_well_formed_strategy_is_accepted() {
        let analysis = analyze(DEMO, "demo", StrategySource::Builtin).expect("analyze");
        let strategy = analysis.strategy;
        assert_eq!(strategy.slug, "demo");
        assert_eq!(strategy.backend, ExecutionBackend::PolarsExpr);
        assert_eq!(strategy.entry_points, vec![ENTRY_FILTER.to_string()]);
        assert_eq!(strategy.def.name, "演示策略");
        assert_eq!(strategy.def.params.len(), 1);
        assert_eq!(strategy.def.params[0].id, "period");
        assert_eq!(strategy.def.scoring.len(), 2);
        assert_eq!(
            strategy.def.scoring_directions.get("rsi14"),
            Some(&ScoreDirection::Low)
        );
        assert_eq!(strategy.def.stop_loss, Some(0.08));
        assert_eq!(strategy.def.max_hold_days, Some(10));
        assert_eq!(strategy.def.lookback_days, Some(60));
        assert_eq!(strategy.def.basic_filter.price_min, Some(3.0));
        // The derived columns join the declared ones.
        assert!(strategy.required_features.contains("close"));
        assert!(strategy.required_features.contains("ma20"));
        assert_eq!(strategy.code_sha256.len(), 64);
    }

    #[test]
    fn the_id_must_match_the_file_stem() {
        let problems = analyze(DEMO, "other", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("文件名")));
    }

    #[test]
    fn a_missing_meta_is_refused() {
        let problems = analyze("X = 1\n", "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("META")));
    }

    #[test]
    fn the_backend_and_the_entry_point_must_agree() {
        let source = DEMO.replace(
            "EXECUTION_BACKEND = \"polars_expr\"",
            "EXECUTION_BACKEND = \"python_history_legacy\"",
        );
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems
            .iter()
            .any(|p| p.message.contains("filter_history")));
    }

    #[test]
    fn two_entry_points_are_refused() {
        let source = format!(
            "{}\n\ndef filter_history(df, params):\n    return df\n",
            DEMO.trim_end()
        );
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems
            .iter()
            .any(|p| p.message.contains("只能声明一个入口函数")));
    }

    #[test]
    fn a_forbidden_import_is_refused() {
        let source = DEMO.replace("import polars as pl", "import polars as pl\nimport os");
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("os")));
    }

    #[test]
    fn a_forbidden_call_is_refused() {
        let source = DEMO.replace("pl.col(\"ma20\")", "eval(\"ma20\")");
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("eval")));
    }

    #[test]
    fn a_dunder_attribute_is_refused() {
        let source = DEMO.replace("pl.col(\"ma20\")", "df.__class__");
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("__class__")));
    }

    #[test]
    fn an_empty_asset_type_list_is_refused() {
        let source = DEMO.replace("\"asset_types\": [\"stock\"],", "\"asset_types\": [],");
        let problems = analyze(&source, "demo", StrategySource::Builtin).expect_err("must fail");
        assert!(problems.iter().any(|p| p.message.contains("asset_types")));
    }

    #[test]
    fn the_legacy_backend_is_inferred_from_the_entry_point() {
        let source = r#""""Legacy."""
import polars as pl

META = {"id": "legacy", "name": "老接口", "asset_types": ["stock"], "timeframes": ["1d"]}


def filter_history(df: pl.DataFrame, params: dict) -> pl.DataFrame:
    return df
"#;
        let analysis = analyze(source, "legacy", StrategySource::Builtin).expect("analyze");
        assert_eq!(
            analysis.strategy.backend,
            ExecutionBackend::PythonHistoryLegacy
        );
    }

    #[test]
    fn the_sha256_is_the_content_address() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_ne!(sha256_hex(DEMO), sha256_hex("other"));
    }
}
