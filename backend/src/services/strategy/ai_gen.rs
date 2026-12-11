//! AI 策略生成（方案 §7.6）—— LLM 直接产出 .py 源码。
//!
//! ★ **载体是 .py**（不是 JSON）：LLM 写代码，代码就是策略。
//!
//! ## 六道闸（顺序与 TSP ai_generator.py:314 对齐）
//!
//! | # | 闸 | 失败语义 |
//! | :--- | :--- | :--- |
//! | 1 | 代码块提取 | 400 validation.strategy_code |
//! | 2 | AST 白名单（Rust 侧 loader.rs） | 400，带行号 |
//! | 3 | 契约语义（META / 入口一致性） | 400 |
//! | 4 | 参数不写死 | 400，提示改用 params.get(...) |
//! | 5 | 依赖列存在 | 400，列出缺失列 |
//! | 6 | 干跑（sidecar 实跑） | 400，带 traceback |
//!
//! **一次自愈重试**：结构类失败触发一次携带错误清单的修复请求（TSP 同）。
//!
//! ## 落盘
//!
//! 走 code.rs 的**写-验-撤**（先验 → 写 → 从磁盘读回再验 → 失败回滚），
//! 落盘目录是 data/strategies/ai/，research_only=True。
//! **不自动发布** —— 发布是人的动作，走 POST /strategies/{slug}/publish。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::services::factor::registry;
use crate::services::strategy::loader;
use crate::services::strategy::types::StrategySource;

/// The request body of POST /api/v1/strategies/ai/generate.
#[derive(Debug, Clone, Deserialize)]
pub struct GenerateRequest {
    /// What the user wants the strategy to do.
    pub prompt: String,
    /// The target strategy id — must start with "ai_".
    #[serde(default)]
    pub slug: Option<String>,
    /// The display name.
    #[serde(default)]
    pub name: Option<String>,
    /// The asset classes the strategy applies to.
    #[serde(default)]
    pub asset_types: Option<Vec<String>>,
}

/// What one generation attempt produced.
#[derive(Debug, Clone, Serialize)]
pub struct GenerationOutcome {
    /// The generated source — **not** written to disk yet.
    pub code: String,
    /// The strategy id the source declares (or the requested one).
    pub slug: String,
    /// How many attempts it took (1 = no self-heal needed).
    pub attempts: u32,
    /// The gate results of the accepted attempt.
    pub gates: Vec<GateResult>,
    /// Non-fatal remarks.
    pub warnings: Vec<String>,
}

/// One gate's verdict.
#[derive(Debug, Clone, Serialize)]
pub struct GateResult {
    /// The gate number (1..=6).
    pub gate: u8,
    /// The gate's name.
    pub name: String,
    /// Whether the gate passed.
    pub ok: bool,
    /// The problems it found.
    pub problems: Vec<String>,
}

/// The gate numbers, in order.
pub const GATE_EXTRACT: u8 = 1;
pub const GATE_AST: u8 = 2;
pub const GATE_CONTRACT: u8 = 3;
pub const GATE_PARAMS: u8 = 4;
pub const GATE_COLUMNS: u8 = 5;
pub const GATE_DRY_RUN: u8 = 6;

/// The prompt is too long — the model would truncate the contract.
pub const MAX_PROMPT_CHARS: usize = 8000;

/// The code fence character. Built from a char escape so this source has
/// no literal backtick sequence.
const FENCE: char = '\u{60}';

/// Wrap a body in a code fence.
fn fenced(tag: &str, body: &str) -> String {
    let fence = format!("{FENCE}{FENCE}{FENCE}");
    format!("{fence}{tag}\n{body}\n{fence}")
}

/// Pull the Python source out of a model reply.
///
/// The model wraps the code in a fenced block most of the time, but not
/// always. This accepts three shapes, in order:
///
/// 1. a fenced block tagged "python";
/// 2. a fenced block with no tag;
/// 3. the whole reply, when it already looks like Python.
///
/// Gate 1 (§7.6): no code block → 400.
pub fn extract_python_code(reply: &str) -> Option<String> {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1 — a python fence.
    if let Some(code) = fenced_block(trimmed, Some("python")) {
        return Some(code);
    }
    // 2 — an untagged fence.
    if let Some(code) = fenced_block(trimmed, None) {
        return Some(code);
    }
    // 3 — the whole reply, when it parses as Python.
    if looks_like_python(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

/// Extract the content of a fenced code block.
fn fenced_block(text: &str, tag: Option<&str>) -> Option<String> {
    let marker = format!("{FENCE}{FENCE}{FENCE}");
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if !trimmed.starts_with(&marker) {
            continue;
        }
        let info = trimmed.trim_start_matches(&marker).trim();
        let matches = match tag {
            Some(tag) => info.eq_ignore_ascii_case(tag),
            None => info.is_empty(),
        };
        if !matches {
            continue;
        }
        let mut body = String::new();
        for inner in lines.by_ref() {
            if inner.trim().starts_with(&marker) {
                break;
            }
            body.push_str(inner);
            body.push('\n');
        }
        let code = body.trim().to_string();
        if !code.is_empty() {
            return Some(code);
        }
    }
    None
}

/// Does the text look like Python source?
fn looks_like_python(text: &str) -> bool {
    text.contains("META") || text.contains("def filter") || text.contains("import polars")
}

/// The contract section of the system prompt (§7.0).
///
/// Written as a list of lines so the source stays readable — the whole
/// table is one string per row.
const CONTRACT_LINES: &[&str] = &[
    "## 载体契约（一个文件就是一个策略）",
    "模块级声明是唯一契约，Rust 侧只读这些名字：",
    "",
    "| 名字 | 含义 |",
    "| :--- | :--- |",
    "| META | 元数据 dict（id / name / description / tags / asset_types / timeframes / params / basic_filter / scoring / scoring_directions） |",
    "| EXECUTION_BACKEND | 入口后端，本期只支持 polars_expr |",
    "| filter(df, params) | **入场掩码**，返回 pl.Expr（布尔） |",
    "| filter_exit(df, params) | 可选的**出场掩码**，返回 pl.Expr |",
    "| REQUIRED_FEATURES | 策略需要哪些列（set of str） |",
    "| STOP_LOSS / MAX_HOLD_DAYS / LOOKBACK_DAYS | 风控与预热 |",
    "",
    "## 硬性要求",
    "1. META.id 必须以 ai_ 开头，且与文件名一致。",
    "2. META.params 里的每项都要有 id / label / type / default。**阈值不许写死在函数体里** —— 阈值必须写成 params.get(\"<id>\", <默认值>)。",
    "3. **因子由引擎算好下发**，你只读列，不重算因子。列名见下面的因子清单。",
    "4. 只能 import polars as pl，不许导入任何其它模块。",
    "5. META.scoring 的权重必须非负有限；scoring_directions 只允许 high / low。",
    "6. 输出**一个** python 代码块，块外不要写解释。",
];

/// The skeleton the prompt shows the model (§7.6).
const SKELETON: &str = r#"import polars as pl

META: dict = {
    "id": "ai_example",
    "name": "示例策略",
    "description": "一句话说清这个策略在做什么。",
    "tags": ["示例"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "rsi_max",
            "label": "RSI 上限",
            "type": "int",
            "default": 30,
            "min": 5,
            "max": 50,
        },
    ],
    "scoring": {"momentum20": 1.0},
    "scoring_directions": {"momentum20": "high"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.08
MAX_HOLD_DAYS = 10
LOOKBACK_DAYS = 60

REQUIRED_FEATURES = {"close", "rsi14", "momentum20"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码。"""
    rsi_max = float(params.get("rsi_max", 30))
    return (pl.col("rsi14") < rsi_max) & (pl.col("close") > 0)


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码。"""
    return pl.col("rsi14") > 70
"#;

/// Build the system prompt.
///
/// The prompt carries the **contract constant table** (§7.0), the current
/// factor registry snapshot and the AST policy. All three come from the
/// code — the prompt is generated, not hand-written, so it cannot drift
/// from the gates.
pub fn build_system_prompt() -> String {
    let policy = loader::policy_summary();
    let mut out = String::new();
    out.push_str("你是一个 A 股量化策略工程师。你要写出一个**完整的 Python 策略文件**。\n\n");
    for line in CONTRACT_LINES {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("\n## AST 白名单（违反即拒绝）\n");
    out.push_str(&format!(
        "允许导入：{}\n禁止模块：{}\n禁止调用：{}\n\n",
        policy.allowed_imports.join(", "),
        policy.forbidden_modules.join(", "),
        policy.forbidden_calls.join(", "),
    ));
    out.push_str("## 当前可用因子\n");
    out.push_str(&factor_snapshot());
    out.push_str("\n## 示例骨架\n\n");
    out.push_str(&fenced("python", SKELETON));
    out.push('\n');
    out
}

/// The factor registry snapshot — id + label + group + direction.
///
/// The AI must not invent factor ids: the panel only carries the columns
/// the engine materialised.
pub fn factor_snapshot() -> String {
    let catalog = registry::catalog();
    let mut out = String::new();
    for spec in &catalog {
        out.push_str(&format!(
            "- {} —— {}（{}，方向 {}）\n",
            spec.id,
            spec.label,
            spec.group.label(),
            spec.direction.as_str(),
        ));
    }
    if out.is_empty() {
        out.push_str("- （因子目录为空）\n");
    }
    out
}

/// Build the user prompt.
pub fn build_user_prompt(request: &GenerateRequest) -> AppResult<String> {
    let prompt = request.prompt.trim();
    if prompt.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(AppError::ValidationPromptTooLong(MAX_PROMPT_CHARS));
    }
    let mut out = String::new();
    if let Some(slug) = request.slug.as_deref() {
        out.push_str(&format!(
            "策略 id 必须是 {slug}（META.id 与文件名都要用它）。\n"
        ));
    }
    if let Some(name) = request.name.as_deref() {
        out.push_str(&format!("策略显示名：{name}\n"));
    }
    if let Some(asset_types) = request.asset_types.as_deref() {
        if !asset_types.is_empty() {
            out.push_str(&format!("适用资产类别：{}\n", asset_types.join(", ")));
        }
    }
    out.push_str("\n需求：\n");
    out.push_str(prompt);
    Ok(out)
}

/// The repair prompt — the failed attempt plus the gate's complaints.
pub fn build_repair_prompt(
    request: &GenerateRequest,
    failed_code: &str,
    problems: &[String],
) -> AppResult<String> {
    let mut out = build_user_prompt(request)?;
    out.push_str("\n\n## 上一次生成的代码（未通过校验）\n\n");
    out.push_str(&fenced("python", failed_code));
    out.push_str("\n\n## 校验错误（必须全部修掉）\n");
    for problem in problems {
        out.push_str(&format!("- {problem}\n"));
    }
    out.push_str("\n请重新输出**一个**完整的 python 代码块。\n");
    Ok(out)
}

/// The columns a generated strategy may reference.
///
/// The engine materialises the factor registry's columns plus the base
/// bars — anything else does not exist on the panel, so a strategy that
/// reads it fails at dry-run with a confusing error.
pub fn available_columns() -> BTreeSet<String> {
    let mut out: BTreeSet<String> = registry::catalog().into_iter().map(|s| s.id).collect();
    for base in [
        "open",
        "high",
        "low",
        "close",
        "volume",
        "amount",
        "change_pct",
        "turnover_pct",
        "prev_close",
        "limit_up",
        "consecutive_limit_ups",
        "pe_ttm",
        "pb",
        "market_cap",
        "float_cap",
        "vwap",
    ] {
        out.insert(base.to_string());
    }
    out
}

/// Run the static gates (1-5) — everything that does not need the sidecar.
///
/// Gate 6 (the dry run) needs the runtime, so the caller runs it after
/// this returns Ok.
pub fn run_static_gates(code: &str, slug: &str, columns: &BTreeSet<String>) -> Vec<GateResult> {
    let mut gates = Vec::new();

    // Gate 1 — the code block.
    let extracted = extract_python_code(code);
    gates.push(GateResult {
        gate: GATE_EXTRACT,
        name: "代码块提取".to_string(),
        ok: extracted.is_some(),
        problems: if extracted.is_some() {
            Vec::new()
        } else {
            vec!["回复里找不到 Python 代码块".to_string()]
        },
    });

    // Gates 2 + 3 — the AST whitelist and the contract semantics. Both
    // live in the loader, and the loader returns **every** problem at
    // once — the model needs the whole list to fix it in one pass.
    match loader::analyze(code, slug, StrategySource::Ai) {
        Ok(_) => {
            gates.push(GateResult {
                gate: GATE_AST,
                name: "AST 白名单".to_string(),
                ok: true,
                problems: Vec::new(),
            });
            gates.push(GateResult {
                gate: GATE_CONTRACT,
                name: "契约语义".to_string(),
                ok: true,
                problems: Vec::new(),
            });
        }
        Err(problems) => {
            // The loader's problems are not tagged by gate. Split them:
            // a problem that mentions the declaration is contract-level,
            // anything else is the safety gate.
            let mut contract: Vec<String> = Vec::new();
            let mut ast: Vec<String> = Vec::new();
            for problem in problems {
                if is_contract_problem(&problem.message) {
                    contract.push(problem.message);
                } else {
                    ast.push(problem.message);
                }
            }
            gates.push(GateResult {
                gate: GATE_AST,
                name: "AST 白名单".to_string(),
                ok: ast.is_empty(),
                problems: ast,
            });
            gates.push(GateResult {
                gate: GATE_CONTRACT,
                name: "契约语义".to_string(),
                ok: contract.is_empty(),
                problems: contract,
            });
        }
    }

    // Gate 4 — the thresholds must not be hardcoded.
    let thresholds = hardcoded_thresholds(code);
    gates.push(GateResult {
        gate: GATE_PARAMS,
        name: "参数不写死".to_string(),
        ok: thresholds.is_empty(),
        problems: thresholds,
    });

    // Gate 5 — every referenced column must exist on the panel.
    let missing = missing_columns(code, columns);
    gates.push(GateResult {
        gate: GATE_COLUMNS,
        name: "依赖列存在".to_string(),
        ok: missing.is_empty(),
        problems: missing
            .into_iter()
            .map(|c| format!("列 {c} 不在可用列里（引擎不会物化它）"))
            .collect(),
    });

    gates
}

/// Is this loader problem about the **declaration** rather than the
/// safety whitelist?
fn is_contract_problem(problem: &str) -> bool {
    const CONTRACT_MARKERS: &[&str] = &[
        "META",
        "EXECUTION_BACKEND",
        "入口函数",
        "asset_types",
        "timeframes",
        "评分",
        "必须声明",
        "不得声明",
        "本期不支持",
    ];
    CONTRACT_MARKERS.iter().any(|m| problem.contains(m))
}

/// The columns the source references but the panel does not carry.
///
/// Gate 5 (§7.6): the pl.col references plus the declared
/// REQUIRED_FEATURES must all exist on the panel.
pub fn missing_columns(code: &str, columns: &BTreeSet<String>) -> Vec<String> {
    let Ok(module) = crate::services::strategy::pyparse::PyModule::parse(code) else {
        return Vec::new();
    };
    let mut referenced: BTreeSet<String> = module.columns();
    // The declared set comes from the loader (it merges both sources).
    if let Ok(analysis) = loader::analyze(code, "", StrategySource::Ai) {
        referenced.extend(analysis.strategy.required_features.iter().cloned());
    }
    let mut missing: Vec<String> = referenced
        .into_iter()
        .filter(|c| !columns.contains(c))
        .collect();
    missing.sort();
    missing
}

/// The hardcoded thresholds in the source (§7.6 gate 4).
///
/// A threshold is a numeric literal compared against a column — the model
/// is told to write a params.get lookup instead. The scan is a **heuristic**
/// on the token stream: it looks for a comparison whose right-hand side is
/// a bare number.
pub fn hardcoded_thresholds(code: &str) -> Vec<String> {
    use crate::services::strategy::pyparse::TokKind;
    let Ok(module) = crate::services::strategy::pyparse::PyModule::parse(code) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for line in &module.lines {
        // Only the function bodies — the module-level constants are the
        // declaration contract (META's defaults are allowed).
        if line.indent == 0 {
            continue;
        }
        let tokens = &line.tokens;
        for (i, token) in tokens.iter().enumerate() {
            if !matches!(token.kind, TokKind::Int | TokKind::Float) {
                continue;
            }
            // The literal must be the right-hand side of a comparison.
            let previous = i.checked_sub(1).and_then(|p| tokens.get(p));
            let is_comparison = previous
                .map(|p| {
                    p.kind == TokKind::Op
                        && matches!(p.text.as_str(), "<" | ">" | "<=" | ">=" | "==" | "!=")
                })
                .unwrap_or(false);
            if !is_comparison {
                continue;
            }
            // A params.get default belongs to the declaration, not to a
            // comparison. Detect it by looking for a get( pair right
            // before the literal.
            if i >= 2 {
                let a = &tokens[i - 2];
                let b = &tokens[i - 1];
                if a.text == "get" && b.kind == TokKind::Op && b.text == "(" {
                    continue;
                }
            }
            out.push(format!(
                "第 {} 行：阈值 {} 写死了，请改用 params.get 的参数",
                token.line, token.text
            ));
        }
    }
    out
}

/// Generate a strategy with the LLM.
///
/// The flow (方案 §7.6):
///
/// 1. ask the model for the source;
/// 2. run the gates;
/// 3. on a **structural** failure, ask once more with the error list
///    (the self-heal retry — TSP does the same);
/// 4. hand the accepted source back — **nothing is written to disk**.
pub async fn generate(
    llm: &dyn crate::adapters::llm::LlmProvider,
    creds: &crate::services::ai::AiCreds,
    request: &GenerateRequest,
) -> AppResult<GenerationOutcome> {
    use crate::adapters::llm::{ChatMessage, ChatOptions, ChatRole};

    let system = build_system_prompt();
    let user = build_user_prompt(request)?;
    let columns = available_columns();

    // The slug the source must declare — the file name and META.id must
    // agree (the loader's contract check).
    let slug = request
        .slug
        .as_deref()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if !slug.is_empty() && !slug.starts_with("ai_") {
        return Err(AppError::ValidationStrategyCode(format!(
            "AI 策略的 id 必须以 ai_ 开头: {slug}"
        )));
    }

    let options = ChatOptions {
        base_url: creds.base_url.clone(),
        model: creds.model.clone(),
        temperature: Some(0.2),
        max_tokens: creds.max_tokens,
        system_prompt: None,
        tools: None,
    };

    let mut attempts = 0u32;
    let mut last_problems: Vec<String> = Vec::new();
    let mut last_code = String::new();

    // Two rounds: the first ask, and one self-heal retry.
    while attempts < 2 {
        attempts += 1;
        let user_prompt = if attempts == 1 {
            user.clone()
        } else {
            build_repair_prompt(request, &last_code, &last_problems)?
        };
        let messages = vec![
            ChatMessage {
                role: ChatRole::System,
                content: system.clone(),
                tool_call_id: None,
                tool_calls: None,
            },
            ChatMessage {
                role: ChatRole::User,
                content: user_prompt,
                tool_call_id: None,
                tool_calls: None,
            },
        ];

        let reply = collect_reply(llm, &messages, &options, &creds.api_key).await?;
        let Some(code) = extract_python_code(&reply) else {
            last_problems = vec!["回复里找不到 Python 代码块".to_string()];
            last_code = String::new();
            continue;
        };
        last_code = code.clone();

        let gates = run_static_gates(&code, &slug, &columns);
        let problems: Vec<String> = gates
            .iter()
            .filter(|g| !g.ok)
            .flat_map(|g| g.problems.iter().map(|p| format!("[闸 {}] {p}", g.gate)))
            .collect();
        if problems.is_empty() {
            return Ok(GenerationOutcome {
                code,
                slug,
                attempts,
                gates,
                warnings: Vec::new(),
            });
        }
        last_problems = problems;
    }

    // Both rounds failed — the caller gets the last complaint list.
    Err(AppError::ValidationStrategyCode(format!(
        "AI 生成的策略没有通过校验: {}",
        last_problems.join("; ")
    )))
}

/// Collect the model's reply.
///
/// The provider streams; the generator needs the **whole** reply before
/// it can extract the code block, so the tokens are concatenated here.
async fn collect_reply(
    llm: &dyn crate::adapters::llm::LlmProvider,
    messages: &[crate::adapters::llm::ChatMessage],
    options: &crate::adapters::llm::ChatOptions,
    api_key: &str,
) -> AppResult<String> {
    use crate::adapters::llm::StreamEvent;
    let mut rx = llm.chat_stream(messages, options, api_key).await?;
    let mut content = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token(text) => content.push_str(&text),
            StreamEvent::Error(error) => return Err(error),
            _ => {}
        }
    }
    if content.trim().is_empty() {
        return Err(AppError::UpstreamLlmTimeout);
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fenced block — built from the FENCE constant so this test module
    /// has no literal backtick sequence.
    fn fence(tag: &str, body: &str) -> String {
        fenced(tag, body)
    }

    #[test]
    fn a_python_fenced_block_is_extracted() {
        let reply = format!(
            "好的，这是策略：\n\n{}\n\n希望有用",
            fence("python", "import polars as pl\n\nMETA = {}")
        );
        let code = extract_python_code(&reply).expect("the fence must be found");
        assert!(code.contains("import polars as pl"));
        assert!(!code.contains("希望有用"));
    }

    #[test]
    fn an_untagged_fence_is_extracted() {
        let reply = fence("", "import polars as pl");
        let code = extract_python_code(&reply).expect("the fence must be found");
        assert_eq!(code, "import polars as pl");
    }

    #[test]
    fn a_bare_python_reply_is_extracted() {
        let reply = "import polars as pl\nMETA = {\"id\": \"ai_x\"}";
        let code = extract_python_code(reply).expect("the source must be found");
        assert!(code.contains("META"));
    }

    #[test]
    fn prose_without_code_is_refused() {
        assert!(extract_python_code("我不知道怎么写这个策略。").is_none());
        assert!(extract_python_code("   ").is_none());
    }

    #[test]
    fn the_system_prompt_carries_the_contract_and_the_policy() {
        let prompt = build_system_prompt();
        assert!(prompt.contains("META"));
        assert!(prompt.contains("EXECUTION_BACKEND"));
        assert!(prompt.contains("filter(df, params)"));
        // The policy is injected from the loader — the same lists the
        // gates use.
        let policy = loader::policy_summary();
        for module in &policy.forbidden_modules {
            assert!(
                prompt.contains(module),
                "the prompt must name the forbidden module {module}"
            );
        }
    }

    #[test]
    fn the_factor_snapshot_lists_the_registry() {
        let snapshot = factor_snapshot();
        assert!(snapshot.contains("rsi14"), "the snapshot: {snapshot}");
    }

    #[test]
    fn an_empty_prompt_is_refused() {
        let request = GenerateRequest {
            prompt: "   ".to_string(),
            slug: None,
            name: None,
            asset_types: None,
        };
        assert!(build_user_prompt(&request).is_err());
    }

    #[test]
    fn a_too_long_prompt_is_refused() {
        let request = GenerateRequest {
            prompt: "x".repeat(MAX_PROMPT_CHARS + 1),
            slug: None,
            name: None,
            asset_types: None,
        };
        assert!(matches!(
            build_user_prompt(&request),
            Err(AppError::ValidationPromptTooLong(_))
        ));
    }

    #[test]
    fn missing_columns_lists_the_unknown_ones() {
        let code = "import polars as pl\n\ndef filter(df, params):\n    return pl.col(\"close\") > pl.col(\"no_such_column\")\n";
        let columns = available_columns();
        let missing = missing_columns(code, &columns);
        assert!(missing.contains(&"no_such_column".to_string()));
        assert!(!missing.contains(&"close".to_string()));
    }

    #[test]
    fn a_hardcoded_threshold_is_found() {
        let code =
            "import polars as pl\n\ndef filter(df, params):\n    return pl.col(\"rsi14\") > 80\n";
        let found = hardcoded_thresholds(code);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("80"));
    }

    #[test]
    fn a_param_default_is_not_a_hardcoded_threshold() {
        let code = "import polars as pl\n\ndef filter(df, params):\n    limit = float(params.get(\"rsi_max\", 80))\n    return pl.col(\"rsi14\") < limit\n";
        assert!(hardcoded_thresholds(code).is_empty());
    }

    #[test]
    fn the_static_gates_reject_a_forbidden_import() {
        let code = "import os\nimport polars as pl\n\nMETA = {\"id\": \"ai_x\", \"name\": \"x\", \"asset_types\": [\"stock\"], \"timeframes\": [\"1d\"]}\n\nEXECUTION_BACKEND = \"polars_expr\"\n\ndef filter(df, params):\n    return pl.col(\"close\") > 0\n";
        let gates = run_static_gates(code, "ai_x", &available_columns());
        let ast = gates
            .iter()
            .find(|g| g.gate == GATE_AST)
            .expect("the AST gate");
        assert!(!ast.ok, "the os import must be refused");
    }

    #[test]
    fn the_static_gates_accept_a_well_formed_strategy() {
        let code = "import polars as pl\n\nMETA = {\"id\": \"ai_x\", \"name\": \"x\", \"description\": \"d\", \"asset_types\": [\"stock\"], \"timeframes\": [\"1d\"], \"params\": [{\"id\": \"p\", \"label\": \"p\", \"type\": \"int\", \"default\": 1}], \"scoring\": {\"momentum20\": 1.0}}\n\nEXECUTION_BACKEND = \"polars_expr\"\n\nREQUIRED_FEATURES = {\"close\", \"momentum20\"}\n\ndef filter(df, params):\n    limit = float(params.get(\"p\", 1))\n    return pl.col(\"close\") > limit\n";
        let gates = run_static_gates(code, "ai_x", &available_columns());
        for gate in &gates {
            assert!(gate.ok, "gate {} failed: {:?}", gate.gate, gate.problems);
        }
    }

    #[test]
    fn the_static_gates_flag_an_unknown_column() {
        let code = "import polars as pl\n\nMETA = {\"id\": \"ai_x\", \"name\": \"x\", \"asset_types\": [\"stock\"], \"timeframes\": [\"1d\"]}\n\nEXECUTION_BACKEND = \"polars_expr\"\n\ndef filter(df, params):\n    return pl.col(\"no_such_column\") > 0\n";
        let gates = run_static_gates(code, "ai_x", &available_columns());
        let columns = gates
            .iter()
            .find(|g| g.gate == GATE_COLUMNS)
            .expect("the column gate");
        assert!(!columns.ok, "the unknown column must be refused");
    }
}
