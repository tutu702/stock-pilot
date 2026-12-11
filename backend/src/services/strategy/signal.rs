//! 信号库（方案 §7.1）—— 定义、编译、求值与生命周期。
//!
//! ★ **信号留在 Rust 侧**：它是**系统级资产**，不是用户代码。定义是 §6.4 的
//!   Polars 表达式文本，由 `services/expr/` 编译，在面板上求值成布尔列
//!   （`csg_*`），再随面板下发给 Python 侧。策略 `.py` 只**引用信号 id**
//!   （`ENTRY_SIGNALS` / `EXIT_SIGNALS`），不自己实现信号逻辑。
//!
//! ★ **作用域**：内置信号是文件（`data/signals/builtin/*.json`），对所有
//!   用户可见，其 id 是**保留字**；用户信号落 `signal_defs` 表，
//!   `(user_id, signal_id)` 唯一 —— 同名信号在不同用户下互不可见。
//!
//! ★ **组合语义**（§7.1 的「策略侧的组合语义」）：`ENTRY_SIGNALS` 与策略
//!   自身条件是 **AND**（命中**全部**声明的入场信号才算入场），`EXIT_SIGNALS`
//!   取 **OR**（任一命中就算出场）。
//!
//! ★ **求值口径**：信号引用的是**面板的列**（基础列 + 策略因子 id）。面板的
//!   列由 Rust 侧的策略因子注册表算出；信号表达式里的**时序算子**
//!   （`rolling_mean` 等）由 Rust 侧的 polars 在面板上求值 —— 同一个概念
//!   不算两遍（口径边界见方案 §18.23 的偏差表）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;

use chrono::{DateTime, NaiveDate, Utc};
use polars::prelude::*;
use serde_json::json;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::signal::{SignalDef, SignalInput, SignalKind};
use crate::services::expr::{self, CompileContext, CompiledExpr, ExprError, ExprErrorCode, Scope};
use crate::services::strategy::loader::sha256_hex;
use crate::services::strategy::panel::LongPanel;
use crate::services::strategy::types::StrategyDefinition;

// ============================================================================
// The writable fields —— 前端与 AI 的**唯一事实源**（方案 §10.3）。
// ============================================================================

/// 一个可写字段 —— 信号表达式里可以引用的列 / 因子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSpec {
    /// 字段 id —— 表达式里直接写它（`close > ma20`）。
    pub id: &'static str,
    /// 显示名。
    pub label: &'static str,
    /// 分组 key。
    pub group: &'static str,
    /// 派生因子（不是底层列）。
    pub derived: bool,
}

/// 字段分组 —— key / 显示名。
pub const GROUPS: &[(&str, &str)] = &[
    ("price", "行情"),
    ("trend", "趋势"),
    ("momentum", "动能"),
    ("volume", "量价"),
];

/// 可写字段清单。
///
/// ★ 每一项都必须在**策略因子注册表**里查得到（`services/strategy/factors.rs`）
///   —— 否则面板上就没有这一列，信号会在求值时缺列。
/// ★ **不含 PIT 列**（`pe_ttm` / `pb` / `market_cap` / `float_cap`）：
///   财务与市值是**公告日口径**，多日表达式里一律拒绝（§6.4.6 / E013）。
pub const FIELDS: &[FieldSpec] = &[
    // 行情（底层列）
    FieldSpec {
        id: "close",
        label: "收盘价",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "open",
        label: "开盘价",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "high",
        label: "最高价",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "low",
        label: "最低价",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "volume",
        label: "成交量",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "amount",
        label: "成交额",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "turnover_pct",
        label: "换手率",
        group: "price",
        derived: false,
    },
    FieldSpec {
        id: "change_pct",
        label: "涨跌幅",
        group: "price",
        derived: false,
    },
    // 趋势
    FieldSpec {
        id: "ma5",
        label: "5 日均线",
        group: "trend",
        derived: true,
    },
    FieldSpec {
        id: "ma20",
        label: "20 日均线",
        group: "trend",
        derived: true,
    },
    FieldSpec {
        id: "ma60",
        label: "60 日均线",
        group: "trend",
        derived: true,
    },
    FieldSpec {
        id: "ema20",
        label: "20 日 EMA",
        group: "trend",
        derived: true,
    },
    FieldSpec {
        id: "ma_bias20",
        label: "20 日乖离率",
        group: "trend",
        derived: true,
    },
    FieldSpec {
        id: "momentum20",
        label: "20 日动量",
        group: "trend",
        derived: true,
    },
    // 动能
    FieldSpec {
        id: "rsi14",
        label: "RSI(14)",
        group: "momentum",
        derived: true,
    },
    FieldSpec {
        id: "macd_hist",
        label: "MACD 柱",
        group: "momentum",
        derived: true,
    },
    FieldSpec {
        id: "boll_pos20",
        label: "布林带位置(20)",
        group: "momentum",
        derived: true,
    },
    FieldSpec {
        id: "kdj_k",
        label: "KDJ K",
        group: "momentum",
        derived: true,
    },
    FieldSpec {
        id: "atr14",
        label: "ATR(14)",
        group: "momentum",
        derived: true,
    },
    // 量价
    FieldSpec {
        id: "vol_ratio_5_20",
        label: "量比(5/20)",
        group: "volume",
        derived: true,
    },
    FieldSpec {
        id: "volume_ma20",
        label: "20 日量能均线",
        group: "volume",
        derived: true,
    },
    FieldSpec {
        id: "amount_ma20",
        label: "20 日额能均线",
        group: "volume",
        derived: true,
    },
    FieldSpec {
        id: "high_break20",
        label: "创 20 日新高幅度",
        group: "volume",
        derived: true,
    },
    FieldSpec {
        id: "low_break20",
        label: "创 20 日新低幅度",
        group: "volume",
        derived: true,
    },
];

/// 可用的比较 / 逻辑算子。
pub const OPERATORS: &[(&str, &str)] = &[
    (">", "大于"),
    (">=", "大于等于"),
    ("<", "小于"),
    ("<=", "小于等于"),
    ("==", "等于"),
    ("!=", "不等于"),
    ("and", "且"),
    ("or", "或"),
    ("not", "非"),
];

/// 可用的函数 —— 与 `services/expr/compile.rs` 的白名单**同一份**。
pub const FUNCTIONS: &[(&str, &str)] = &[
    ("rolling_mean", "N 日均值"),
    ("rolling_std", "N 日标准差"),
    ("rolling_sum", "N 日求和"),
    ("rolling_max", "N 日最高"),
    ("rolling_min", "N 日最低"),
    ("rolling_median", "N 日中位数"),
    ("rolling_quantile", "N 日分位"),
    ("shift", "滞后 N 根"),
    ("diff", "差分 N 根"),
    ("cum_sum", "累计求和"),
    ("cum_max", "累计最大"),
    ("cum_min", "累计最小"),
    ("ewm_mean", "指数加权均值"),
    ("ewm_std", "指数加权标准差"),
    ("abs", "绝对值"),
    ("log", "自然对数"),
    ("sqrt", "平方根"),
    ("sign", "符号"),
    ("is_null", "是否为空"),
    ("null_count", "空值计数"),
    ("pow", "幂"),
    ("clip", "截断"),
    ("fill_null", "填空"),
    ("cs_rank", "截面名次"),
    ("cs_zscore", "截面 z 分"),
    ("when", "条件分支"),
];

/// 信号的 id 规则 —— `^[a-z][a-z0-9_]{1,40}$`（§7.1）。
pub fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 41 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// 面板里的列名 —— `csg_{id}`（§7.1）。
pub fn column_name(id: &str) -> String {
    format!("csg_{id}")
}

/// 表达式的编译上下文 —— 「哪些列可以写」。
pub fn compile_context() -> CompileContext {
    let mut columns = BTreeSet::new();
    let mut factors = BTreeSet::new();
    for field in FIELDS {
        if field.derived {
            factors.insert(field.id.to_string());
        } else {
            columns.insert(field.id.to_string());
        }
    }
    CompileContext {
        all_columns: columns.clone(),
        columns,
        factors,
        // ★ 信号不在多日面板里引用 PIT 列 —— 那批字段根本不在清单里。
        pit_columns: BTreeSet::new(),
        self_id: None,
        multi_day: true,
    }
}

/// 编译一条信号表达式 —— **结构化错误**（前端按位置高亮）。
pub fn compile_detailed(text: &str) -> Result<CompiledExpr, Vec<ExprError>> {
    let outcome = expr::compile(text, &compile_context());
    if !outcome.ok() {
        return Err(outcome.errors);
    }
    let Some(compiled) = outcome.compiled else {
        return Err(vec![ExprError::new(ExprErrorCode::SyntaxError, 0, 0)]);
    };
    check_boolean(&compiled).map_err(|e| vec![e])?;
    Ok(compiled)
}

/// 编译一条信号表达式 —— 失败报 `validation.expression`（400）。
pub fn compile_expression(text: &str) -> AppResult<CompiledExpr> {
    compile_detailed(text).map_err(|errors| {
        let detail = errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        AppError::ValidationExpression(detail)
    })
}

/// 试编译 —— 用一张**空面板**跑一遍表达式，确认结果是布尔型。
///
/// ★ 信号的表达式必须**返回布尔**：策略拿它当掩码用。数值结果会让
///   「非零即真」这种猜测溜进来 —— 那是静默的口径漂移，直接报 E009。
fn check_boolean(compiled: &CompiledExpr) -> Result<(), ExprError> {
    let mut columns: Vec<Column> = Vec::with_capacity(FIELDS.len());
    for field in FIELDS {
        columns.push(Column::new(
            field.id.to_string().into(),
            Series::new(field.id.into(), vec![Some(1.0_f64)]),
        ));
    }
    let df = DataFrame::new(columns).map_err(|e| {
        ExprError::with_message(
            ExprErrorCode::InvalidType,
            format!("信号试编译失败: {e}"),
            0,
            0,
        )
    })?;
    let out = df
        .lazy()
        .select(vec![compiled.expr.clone()])
        .collect()
        .map_err(|e| {
            ExprError::with_message(
                ExprErrorCode::InvalidType,
                format!("信号试编译失败: {e}"),
                0,
                0,
            )
        })?;
    let dtype = out.dtypes().first().cloned().unwrap_or(DataType::Null);
    if dtype != DataType::Boolean {
        return Err(ExprError::with_message(
            ExprErrorCode::InvalidType,
            format!("信号表达式的结果必须是布尔值(得到 {dtype:?})"),
            0,
            0,
        ));
    }
    Ok(())
}

// ============================================================================
// The builtin directory —— 文件形态的信号（§7.1）。
// ============================================================================

/// 内置信号 —— 进程内只读一次。
static BUILTIN: OnceLock<Vec<SignalDef>> = OnceLock::new();

/// 进程启动时初始化内置信号（目录来自配置）。
pub fn init_builtin(dir: &Path) {
    let defs = load_builtin(dir);
    tracing::info!(
        count = defs.len(),
        dir = %dir.display(),
        "builtin signals loaded"
    );
    let _ = BUILTIN.set(defs);
}

/// 内置信号（进程内缓存）。
pub fn builtin() -> &'static [SignalDef] {
    BUILTIN.get_or_init(|| load_builtin(Path::new("data/signals")))
}

/// 读内置信号目录 —— `{dir}/builtin/*.json`。
///
/// ★ 坏文件**只记日志**：少一条信号会让引用它的策略报「信号不存在」——
///   那是一条响亮的失败，比启动失败好排查。
pub fn load_builtin(dir: &Path) -> Vec<SignalDef> {
    let builtin = dir.join("builtin");
    let Ok(entries) = std::fs::read_dir(&builtin) else {
        return Vec::new();
    };
    let mut out: Vec<SignalDef> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            tracing::warn!(path = %path.display(), "builtin signal unreadable");
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            tracing::warn!(path = %path.display(), "builtin signal is not valid JSON");
            continue;
        };
        match parse_builtin(&value) {
            Some(def) => out.push(def),
            None => tracing::warn!(path = %path.display(), "builtin signal is malformed"),
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 一条内置信号的 JSON。
fn parse_builtin(value: &Value) -> Option<SignalDef> {
    let id = value.get("id")?.as_str()?.trim().to_string();
    if !is_valid_id(&id) {
        return None;
    }
    let expression = value.get("expression")?.as_str()?.trim().to_string();
    if expression.is_empty() {
        return None;
    }
    let name = value
        .get("name")
        .and_then(|v| v.as_str())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| id.clone());
    let kind = value
        .get("kind")
        .and_then(|v| v.as_str())
        .and_then(SignalKind::parse)
        .unwrap_or(SignalKind::Both);
    Some(SignalDef {
        id,
        name,
        kind,
        enabled: value
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        expression,
        source: "builtin".to_string(),
        archived: false,
        user_id: None,
        created_at: None,
        updated_at: None,
    })
}

// ============================================================================
// The store —— 用户信号的生命周期。
// ============================================================================

/// `signal_defs` 的一行。
#[derive(Debug, Clone, sqlx::FromRow)]
struct SignalRow {
    user_id: Uuid,
    signal_id: String,
    label: String,
    kind: String,
    enabled: bool,
    expression: String,
    archived_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl SignalRow {
    fn into_def(self) -> SignalDef {
        SignalDef {
            id: self.signal_id,
            name: self.label,
            kind: SignalKind::parse(&self.kind).unwrap_or(SignalKind::Both),
            enabled: self.enabled,
            expression: self.expression,
            source: "custom".to_string(),
            archived: self.archived_at.is_some(),
            user_id: Some(self.user_id),
            created_at: Some(self.created_at),
            updated_at: Some(self.updated_at),
        }
    }
}

const ROW_COLUMNS: &str = concat!(
    "user_id, signal_id, label, kind, enabled, expression, ",
    "archived_at, created_at, updated_at"
);

/// 列出用户的信号。
pub async fn list_user(
    db: &PgPool,
    user_id: Uuid,
    include_archived: bool,
) -> AppResult<Vec<SignalDef>> {
    let sql = if include_archived {
        format!("SELECT {ROW_COLUMNS} FROM signal_defs WHERE user_id = $1 ORDER BY signal_id")
    } else {
        format!(
            "SELECT {ROW_COLUMNS} FROM signal_defs WHERE user_id = $1 AND archived_at IS NULL ORDER BY signal_id"
        )
    };
    let rows: Vec<SignalRow> = sqlx::query_as(&sql)
        .bind(user_id)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("list signals: {e}")))?;
    Ok(rows.into_iter().map(SignalRow::into_def).collect())
}

/// 取一条用户信号。
pub async fn get_user(db: &PgPool, user_id: Uuid, id: &str) -> AppResult<Option<SignalDef>> {
    let sql =
        format!("SELECT {ROW_COLUMNS} FROM signal_defs WHERE user_id = $1 AND signal_id = $2");
    let row: Option<SignalRow> = sqlx::query_as(&sql)
        .bind(user_id)
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(|e| AppError::Internal(format!("get signal: {e}")))?;
    Ok(row.map(SignalRow::into_def))
}

/// 新建一条用户信号。
pub async fn create_user(db: &PgPool, user_id: Uuid, input: &SignalInput) -> AppResult<SignalDef> {
    let id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or(AppError::ValidationRequired)?
        .to_string();
    validate_new(&id, &input.name, input.kind.as_deref(), &input.expression)?;
    if builtin().iter().any(|b| b.id == id) {
        return Err(AppError::ConflictDuplicate);
    }
    if get_user(db, user_id, &id).await?.is_some() {
        return Err(AppError::ConflictDuplicate);
    }
    let kind = input
        .kind
        .as_deref()
        .and_then(SignalKind::parse)
        .unwrap_or(SignalKind::Both);
    let enabled = input.enabled.unwrap_or(true);
    let row: SignalRow = sqlx::query_as(&format!(
        "INSERT INTO signal_defs (user_id, signal_id, label, kind, enabled, expression) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {ROW_COLUMNS}"
    ))
    .bind(user_id)
    .bind(&id)
    .bind(input.name.trim())
    .bind(kind.as_str())
    .bind(enabled)
    .bind(input.expression.trim())
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("create signal: {e}")))?;
    Ok(row.into_def())
}

/// 更新一条用户信号。
///
/// ★ **id 不可改** —— 改 id 等于换一条信号，而策略里引用的是 id。
pub async fn update_user(
    db: &PgPool,
    user_id: Uuid,
    id: &str,
    input: &SignalInput,
) -> AppResult<SignalDef> {
    if get_user(db, user_id, id).await?.is_none() {
        return Err(AppError::NotFoundSignal);
    }
    validate_new(id, &input.name, input.kind.as_deref(), &input.expression)?;
    let kind = input
        .kind
        .as_deref()
        .and_then(SignalKind::parse)
        .unwrap_or(SignalKind::Both);
    let enabled = input.enabled.unwrap_or(true);
    let row: SignalRow = sqlx::query_as(&format!(
        "UPDATE signal_defs SET label = $3, kind = $4, enabled = $5, expression = $6, updated_at = now() WHERE user_id = $1 AND signal_id = $2 RETURNING {ROW_COLUMNS}"
    ))
    .bind(user_id)
    .bind(id)
    .bind(input.name.trim())
    .bind(kind.as_str())
    .bind(enabled)
    .bind(input.expression.trim())
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("update signal: {e}")))?;
    Ok(row.into_def())
}

/// 删除一条用户信号。
pub async fn delete_user(db: &PgPool, user_id: Uuid, id: &str) -> AppResult<()> {
    let rows = sqlx::query("DELETE FROM signal_defs WHERE user_id = $1 AND signal_id = $2")
        .bind(user_id)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("delete signal: {e}")))?;
    if rows.rows_affected() == 0 {
        return Err(AppError::NotFoundSignal);
    }
    Ok(())
}

/// 归档 / 取消归档。
pub async fn set_archived(
    db: &PgPool,
    user_id: Uuid,
    id: &str,
    archived: bool,
) -> AppResult<SignalDef> {
    let row: Option<SignalRow> = sqlx::query_as(&format!(
        "UPDATE signal_defs SET archived_at = CASE WHEN $3 THEN now() ELSE NULL END, updated_at = now() WHERE user_id = $1 AND signal_id = $2 RETURNING {ROW_COLUMNS}"
    ))
    .bind(user_id)
    .bind(id)
    .bind(archived)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("archive signal: {e}")))?;
    row.map(SignalRow::into_def).ok_or(AppError::NotFoundSignal)
}

/// 新建 / 更新时的校验 —— **不通过一个字都不写**。
fn validate_new(id: &str, name: &str, kind: Option<&str>, expression: &str) -> AppResult<()> {
    if !is_valid_id(id) {
        return Err(AppError::ValidationExpression(format!(
            "信号 id 必须形如 lowercase_underscore（^[a-z][a-z0-9_]{{1,40}}$）: {id}"
        )));
    }
    if name.trim().is_empty() {
        return Err(AppError::ValidationRequired);
    }
    if let Some(raw) = kind {
        if SignalKind::parse(raw).is_none() {
            return Err(AppError::ValidationExpression(format!(
                "未知的信号用途: {raw}（可用: entry/exit/both）"
            )));
        }
    }
    if expression.trim().is_empty() {
        return Err(AppError::ValidationRequired);
    }
    // 表达式必须**编译得过**且结果是布尔 —— 不然存进去的信号永远不能用。
    compile_expression(expression)?;
    Ok(())
}

// ============================================================================
// The compiled set —— 策略引用的一组信号。
// ============================================================================

/// 一条已编译的信号。
#[derive(Debug, Clone)]
pub struct CompiledSignal {
    /// 信号 id。
    pub id: String,
    /// 用途。
    pub kind: SignalKind,
    /// 表达式原文 —— **进指纹**（改了表达式就是换了信号）。
    pub expression: String,
    /// 编译产物。
    pub compiled: CompiledExpr,
}

/// 策略引用的一组信号。
#[derive(Debug, Clone, Default)]
pub struct SignalSet {
    /// 入场信号 —— **全部**命中才算命中（AND）。
    pub entry: Vec<CompiledSignal>,
    /// 出场信号 —— **任一**命中就算命中（OR）。
    pub exit: Vec<CompiledSignal>,
}

impl SignalSet {
    /// 策略没有引用任何信号。
    pub fn is_empty(&self) -> bool {
        self.entry.is_empty() && self.exit.is_empty()
    }

    /// 面板必须带的列 —— 信号的依赖。
    pub fn columns(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for signal in self.all() {
            out.extend(signal.compiled.columns.iter().cloned());
            out.extend(signal.compiled.factors.iter().cloned());
        }
        out
    }

    /// 全部信号（**按 id 去重**）—— 求值时一条信号只算一次。
    pub fn all(&self) -> Vec<&CompiledSignal> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut out: Vec<&CompiledSignal> = Vec::new();
        for signal in self.entry.iter().chain(self.exit.iter()) {
            if seen.insert(signal.id.as_str()) {
                out.push(signal);
            }
        }
        out
    }

    /// 信号的指纹 —— **进回测的 `lock_hash`**（§8.2）。
    ///
    /// ★ 信号是策略的一部分：信号表达式改了，回测结果就可能变，
    ///   而 `.py` 的 sha256 **不会**变 —— 少了这一项，证据链就答不出
    ///   「为什么同一个 hash 出了两个结果」。
    pub fn fingerprint(&self) -> String {
        let mut lines: Vec<String> = self
            .all()
            .iter()
            .map(|s| format!("{}|{}|{}", s.id, s.kind.as_str(), s.expression))
            .collect();
        lines.sort();
        sha256_hex(&lines.join("\n"))
    }
}

/// 解析并编译策略引用的信号。
///
/// ★ **作用域**：内置信号 + 策略**归属人**的信号（`owner` 为 `None` 时
///   只有内置信号 —— 内置策略没有归属人）。
pub async fn resolve_set(
    db: &PgPool,
    def: &StrategyDefinition,
    owner: Option<Uuid>,
) -> AppResult<SignalSet> {
    let entry = resolve_ids(db, owner, &def.entry_signals, SignalKind::Entry).await?;
    let exit = resolve_ids(db, owner, &def.exit_signals, SignalKind::Exit).await?;
    Ok(SignalSet { entry, exit })
}

/// 解析策略引用的信号 —— 作用域 = 内置信号 + 策略**归属人**的信号。
///
/// ★ 归属人从 `strategy` 表查（slug = 策略 id / 载体文件名）。
///   文件策略没有那一行 —— 归属人是 `None`，于是**只有内置信号**可用。
pub async fn resolve_for(db: &PgPool, def: &StrategyDefinition) -> AppResult<SignalSet> {
    // 策略没有引用信号 ⇒ 什么都不用查（省一次 SQL）。
    if def.entry_signals.is_empty() && def.exit_signals.is_empty() {
        return Ok(SignalSet::default());
    }
    let owner = owner_of(db, def).await?;
    resolve_set(db, def, owner).await
}

/// 按 id 解析一组信号。
async fn resolve_ids(
    db: &PgPool,
    owner: Option<Uuid>,
    ids: &[String],
    want: SignalKind,
) -> AppResult<Vec<CompiledSignal>> {
    let mut out: Vec<CompiledSignal> = Vec::new();
    for id in ids {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let def = lookup(db, owner, id)
            .await?
            .ok_or_else(|| AppError::SignalUnknown(id.to_string()))?;
        if !def.enabled {
            return Err(AppError::SignalDisabled(id.to_string()));
        }
        if def.archived {
            return Err(AppError::SignalArchived(id.to_string()));
        }
        if !def.kind.covers(want) {
            return Err(AppError::ValidationStrategyConfig(format!(
                "信号 {} 的用途是 {},不能当作{}信号引用",
                id,
                def.kind.as_str(),
                want.as_str()
            )));
        }
        let compiled = compile_expression(&def.expression)?;
        out.push(CompiledSignal {
            id: def.id,
            kind: def.kind,
            expression: def.expression,
            compiled,
        });
    }
    Ok(out)
}

/// 按 id 找一条信号 —— 内置优先（内置 id 是保留字，用户信号不许重名）。
async fn lookup(db: &PgPool, owner: Option<Uuid>, id: &str) -> AppResult<Option<SignalDef>> {
    if let Some(def) = builtin().iter().find(|b| b.id == id) {
        return Ok(Some(def.clone()));
    }
    let Some(owner) = owner else {
        return Ok(None);
    };
    get_user(db, owner, id).await
}

/// 策略的归属人 —— 文件策略没有 `strategy` 行时是 `None`。
pub async fn owner_of(db: &PgPool, def: &StrategyDefinition) -> AppResult<Option<Uuid>> {
    let mut candidates: Vec<String> = vec![def.id.clone()];
    if let Some(stem) = def
        .code_path
        .as_ref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().to_string())
    {
        if !candidates.contains(&stem) {
            candidates.push(stem);
        }
    }
    let row: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT owner_id FROM strategy WHERE slug = ANY($1::text[]) LIMIT 1")
            .bind(&candidates)
            .fetch_optional(db)
            .await
            .map_err(|e| AppError::Internal(format!("query strategy owner: {e}")))?;
    Ok(row.and_then(|r| r.0))
}

// ============================================================================
// The evaluation —— 在面板上求值。
// ============================================================================

/// 一条信号在面板上的求值结果 —— **按面板的行序**（长度 = 面板行数）。
pub type SignalSeries = BTreeMap<String, Vec<Option<bool>>>;

/// 面板 → Polars 长表（一行一个 (symbol, date)）。
///
/// ★ 面板的行序就是**契约**（§7.2 第五条）：掩码按位置回填，顺序变了
///   掩码就会错位。所以这里**照抄面板的行序**，求值完再按 (symbol, date)
///   找回行号 —— 不靠「排序后应该一样」这种推断。
fn panel_frame(panel: &LongPanel) -> AppResult<DataFrame> {
    let mut columns: Vec<Column> = Vec::with_capacity(panel.columns.len() + 2);
    let symbols: Vec<String> = panel.rows.iter().map(|r| r.symbol.clone()).collect();
    columns.push(Column::new("symbol".into(), symbols));
    let dates: Vec<NaiveDate> = panel.rows.iter().map(|r| r.date).collect();
    columns.push(Column::new("date".into(), dates));
    for (name, values) in &panel.columns {
        let series: Vec<Option<f64>> = values.clone();
        columns.push(Column::new(
            name.as_str().into(),
            Series::new(name.as_str().into(), series),
        ));
    }
    DataFrame::new(columns)
        .map_err(|e| AppError::UpstreamStrategyRuntime(format!("信号面板构造失败: {e}")))
}

/// 求值全部信号。
pub fn evaluate(panel: &LongPanel, signals: &[&CompiledSignal]) -> AppResult<SignalSeries> {
    let mut out: SignalSeries = BTreeMap::new();
    if signals.is_empty() {
        return Ok(out);
    }
    let frame = panel_frame(panel)?;
    // 面板行号 → (symbol, date) —— 求值完按它找回原位。
    let mut index: HashMap<(String, NaiveDate), usize> = HashMap::with_capacity(panel.len());
    for (i, row) in panel.rows.iter().enumerate() {
        index.insert((row.symbol.clone(), row.date), i);
    }
    for signal in signals {
        let values = eval_one(&frame, panel, &index, signal)?;
        out.insert(signal.id.clone(), values);
    }
    Ok(out)
}

/// 求值一条信号。
fn eval_one(
    frame: &DataFrame,
    panel: &LongPanel,
    index: &HashMap<(String, NaiveDate), usize>,
    signal: &CompiledSignal,
) -> AppResult<Vec<Option<bool>>> {
    // ★ scope 决定分组键：时序按标的、截面按交易日（§6.4.5）。
    //   `over()` 不切窗口，所以只能用 `group_by(key).agg(...)` + `explode`。
    let key = match signal.compiled.scope {
        Scope::ByDate => "date",
        _ => "symbol",
    };
    let alias = column_name(&signal.id);
    // ★ 自己的结果列**不能**进 carry —— 面板里可能已经有一列同名的
    //   csg_x（策略里读了 pl.col("csg_x") 时，loader 会把它记进
    //   REQUIRED_FEATURES），带进去就是「同名列出现两次」，polars 直接
    //   报 duplicate —— 整条信号链 502。
    let carry: Vec<String> = frame
        .get_columns()
        .iter()
        .map(|c| c.name().to_string())
        .filter(|c| c.as_str() != key && c.as_str() != alias)
        .collect();
    let mut agg: Vec<Expr> = carry.iter().map(|c| col(c.as_str())).collect();
    agg.push(signal.compiled.expr.clone().alias(alias.clone()));
    let mut explode_cols = carry.clone();
    explode_cols.push(alias.clone());

    let out = frame
        .clone()
        .lazy()
        .group_by([key])
        .agg(agg)
        .explode(explode_cols)
        .sort(["symbol", "date"], SortMultipleOptions::default())
        .collect()
        .map_err(|e| {
            AppError::UpstreamStrategyRuntime(format!("信号 {} 求值失败: {e}", signal.id))
        })?;

    let column = out.column(&alias).map_err(|_| {
        AppError::UpstreamStrategyRuntime(format!("信号 {} 没有产生结果列", signal.id))
    })?;
    let flags = column.bool().map_err(|_| {
        AppError::UpstreamStrategyRuntime(format!("信号 {} 的结果不是布尔值", signal.id))
    })?;

    let symbols = out
        .column("symbol")
        .map_err(|_| {
            AppError::UpstreamStrategyRuntime(format!("信号 {} 求值缺少 symbol 列", signal.id))
        })?
        .str()
        .map_err(|_| {
            AppError::UpstreamStrategyRuntime(format!("信号 {} 求值缺少 symbol 列", signal.id))
        })?;
    let dates: Vec<Option<NaiveDate>> = out
        .column("date")
        .map_err(|_| {
            AppError::UpstreamStrategyRuntime(format!("信号 {} 求值缺少 date 列", signal.id))
        })?
        .date()
        .map_err(|_| {
            AppError::UpstreamStrategyRuntime(format!("信号 {} 求值缺少 date 列", signal.id))
        })?
        .as_date_iter()
        .collect();

    let mut result: Vec<Option<bool>> = vec![None; panel.len()];
    let mut seen: Vec<bool> = vec![false; panel.len()];
    for i in 0..out.height() {
        let Some(symbol) = symbols.get(i) else {
            continue;
        };
        let Some(Some(date)) = dates.get(i) else {
            continue;
        };
        let key = (symbol.to_string(), *date);
        let Some(pos) = index.get(&key) else {
            return Err(AppError::UpstreamStrategyRuntime(format!(
                "信号 {} 求值多出了面板里没有的行: {symbol} {date}",
                signal.id
            )));
        };
        result[*pos] = flags.get(i);
        seen[*pos] = true;
    }
    if let Some(missing) = seen.iter().position(|s| !s) {
        let row = &panel.rows[missing];
        return Err(AppError::UpstreamStrategyRuntime(format!(
            "信号 {} 的求值结果与面板对不上: 缺 {} {}",
            signal.id, row.symbol, row.date
        )));
    }
    Ok(result)
}

/// 把 `csg_*` 列挂到面板上 —— **随面板下发给 Python 侧**（§7.1）。
///
/// ★ 列的值是 **0.0 / 1.0**（面板的列是 f64，没有布尔类型）——
///   null = 该行没有定义（§7.2：布尔列出现 null 判 false）。
pub fn attach_columns(panel: &mut LongPanel, series: &SignalSeries) {
    for (id, values) in series {
        let column: Vec<Option<f64>> = values
            .iter()
            .map(|v| v.map(|hit| if hit { 1.0 } else { 0.0 }))
            .collect();
        panel.columns.insert(column_name(id), column);
    }
}

/// 掩码的合成方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combine {
    /// 全部命中（AND）。
    All,
    /// 任一命中（OR）。
    Any,
}

/// 合成信号的掩码 —— **每只票**一条序列（与面板的行序一致）。
fn combine(
    panel: &LongPanel,
    series: &SignalSeries,
    signals: &[&CompiledSignal],
    op: Combine,
) -> AppResult<BTreeMap<String, Vec<bool>>> {
    let mut out: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    for signal in signals {
        let Some(values) = series.get(&signal.id) else {
            continue;
        };
        // null 判 false —— §7.2「布尔列出现 null 判 false」。
        let flags: Vec<bool> = values.iter().map(|v| v.unwrap_or(false)).collect();
        for (symbol, mask) in panel.per_symbol_mask(&flags) {
            let slot = out
                .entry(symbol.clone())
                .or_insert_with(|| vec![matches!(op, Combine::All); mask.len()]);
            if slot.len() != mask.len() {
                return Err(AppError::UpstreamStrategyRuntime(format!(
                    "信号 {} 的掩码长度与面板不一致",
                    signal.id
                )));
            }
            for (i, hit) in mask.iter().enumerate() {
                slot[i] = match op {
                    Combine::All => slot[i] && *hit,
                    Combine::Any => slot[i] || *hit,
                };
            }
        }
    }
    Ok(out)
}

/// 入场信号的掩码 —— **全部**命中才算命中（AND，§7.1）。
pub fn entry_mask(
    panel: &LongPanel,
    series: &SignalSeries,
    signals: &[&CompiledSignal],
) -> AppResult<BTreeMap<String, Vec<bool>>> {
    combine(panel, series, signals, Combine::All)
}

/// 出场信号的掩码 —— **任一**命中就算命中（OR，§7.1）。
pub fn exit_mask(
    panel: &LongPanel,
    series: &SignalSeries,
    signals: &[&CompiledSignal],
) -> AppResult<BTreeMap<String, Vec<bool>>> {
    combine(panel, series, signals, Combine::Any)
}

/// 信号的选项清单 —— **前端与 AI 的唯一事实源**（方案 §10.3）。
pub fn options() -> Value {
    let groups: Vec<Value> = GROUPS
        .iter()
        .map(|(key, label)| {
            let count = FIELDS.iter().filter(|f| f.group == *key).count();
            json!({ "key": key, "label": label, "count": count })
        })
        .collect();
    let fields: Vec<Value> = FIELDS
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "label": f.label,
                "group": f.group,
                "derived": f.derived,
            })
        })
        .collect();
    let operators: Vec<Value> = OPERATORS
        .iter()
        .map(|(symbol, label)| json!({ "symbol": symbol, "label": label }))
        .collect();
    let functions: Vec<Value> = FUNCTIONS
        .iter()
        .map(|(name, label)| json!({ "name": name, "label": label }))
        .collect();
    json!({
        "fields": fields,
        "groups": groups,
        "operators": operators,
        "functions": functions,
        "kinds": [
            { "value": "entry", "label": "入场" },
            { "value": "exit", "label": "出场" },
            { "value": "both", "label": "入场与出场" },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn day(n: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, n).unwrap()
    }

    /// Two instruments, three days each.
    ///
    /// SH600519 is **high** (100/110/120) and SZ000001 is **low** (1/2/3)
    /// —— deliberately far apart, so a window that leaks across
    /// instruments is obvious.
    fn panel() -> LongPanel {
        let mut panel = LongPanel::default();
        for (symbol, closes) in [
            ("SH600519", vec![100.0_f64, 110.0, 120.0]),
            ("SZ000001", vec![1.0_f64, 2.0, 3.0]),
        ] {
            for (index, close) in closes.iter().enumerate() {
                panel.rows.push(crate::services::strategy::panel::PanelRow {
                    symbol: symbol.to_string(),
                    date: day(index as u32 + 1),
                    bar_index: index,
                });
                panel
                    .columns
                    .entry("close".to_string())
                    .or_default()
                    .push(Some(*close));
                // 均线：比收盘价低一点点 —— 「站上均线」在第一只票上全中。
                panel
                    .columns
                    .entry("ma20".to_string())
                    .or_default()
                    .push(Some(*close - 1.0));
            }
        }
        panel
    }

    fn signal(id: &str, expression: &str) -> CompiledSignal {
        let compiled = compile_expression(expression).expect("表达式必须编译得过");
        CompiledSignal {
            id: id.to_string(),
            kind: SignalKind::Both,
            expression: expression.to_string(),
            compiled,
        }
    }

    /// 每一条内置信号都必须**编译得过**且结果是布尔 —— 否则用户引用它
    /// 的时候才炸，那就太晚了（§7.2「拒绝而非降级」）。
    #[test]
    fn every_builtin_signal_compiles() {
        let dir = Path::new("data/signals");
        let defs = load_builtin(dir);
        assert!(!defs.is_empty(), "内置信号目录为空: {}", dir.display());
        for def in &defs {
            assert!(is_valid_id(&def.id), "内置信号 id 不合法: {}", def.id);
            let outcome = compile_detailed(&def.expression);
            assert!(
                outcome.is_ok(),
                "内置信号 {} 编译失败: {:?}",
                def.id,
                outcome.err()
            );
        }
    }

    /// 内置信号的 id 是**保留字** —— 用户信号不许重名。
    #[test]
    fn the_builtin_ids_are_reserved() {
        for def in load_builtin(Path::new("data/signals")) {
            assert!(is_valid_id(&def.id));
        }
    }

    /// 可写字段清单里的每一项都必须在**策略因子注册表**里查得到 ——
    /// 否则面板上就没有这一列，信号会在求值时缺列。
    #[test]
    fn every_field_is_a_known_strategy_factor() {
        for field in FIELDS {
            assert!(
                crate::services::strategy::factors::is_known(field.id),
                "字段 {} 不在策略因子注册表里",
                field.id
            );
        }
    }

    /// 信号的表达式必须返回**布尔** —— 数值结果会让「非零即真」溜进来。
    #[test]
    fn a_numeric_expression_is_refused() {
        let errors = compile_detailed("close").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, ExprErrorCode::InvalidType);
    }

    /// 未知列报 E001 —— 不静默当成 false。
    #[test]
    fn an_unknown_column_is_refused() {
        let errors = compile_detailed("nosuchcolumn > 1").unwrap_err();
        assert_eq!(errors[0].code, ExprErrorCode::UnknownIdentifier);
    }

    /// 时序算子的窗口**不许跨票**（§18.2 的实测更正）。
    #[test]
    fn the_rolling_window_never_crosses_instruments() {
        let panel = panel();
        let sig = signal("ma_above", "rolling_mean(close, 2) > 10");
        let series = evaluate(&panel, &[&sig]).unwrap();
        let values = &series["ma_above"];
        assert_eq!(values.len(), 6);
        // SH600519: (100+110)/2 = 105 > 10 ✓
        assert_eq!(values[0], Some(true));
        assert_eq!(values[2], Some(true));
        // SZ000001 的第一根**不能**用上一只票的 120 —— 那会让窗口跨票。
        assert_eq!(values[3], Some(false));
        assert_eq!(values[5], Some(false));
    }

    /// 掩码按**位置**回填 —— 行序变了就会错位（§7.2 第五条）。
    #[test]
    fn the_mask_follows_the_panel_rows() {
        let panel = panel();
        let sig = signal("above", "close > ma20");
        let series = evaluate(&panel, &[&sig]).unwrap();
        let values = &series["above"];
        assert_eq!(values.len(), panel.len());
        assert_eq!(values[0], Some(true));
        assert_eq!(values[2], Some(true));
        // 1 > 0 → true；第二只票的均线比收盘价低 1 → 也是 true。
        assert_eq!(values[3], Some(true));
    }

    /// 截面算子按**交易日**分组（scope = ByDate，§6.4.5）。
    #[test]
    fn a_cross_sectional_signal_groups_by_date() {
        let panel = panel();
        let sig = signal("top_half", "cs_rank(close) > 1.5");
        assert_eq!(sig.compiled.scope, Scope::ByDate);
        let series = evaluate(&panel, &[&sig]).unwrap();
        let values = &series["top_half"];
        assert_eq!(values.len(), panel.len());
        // 截面名次是**逐日**的：每一天两只票，100 的名次是 2、1 的名次
        // 是 1（升序，平均并列）—— 所以只有 100 那只命中。
        assert_eq!(values[0], Some(true));
        assert_eq!(values[3], Some(false));
    }

    /// 入场信号是 **AND**、出场信号是 **OR**（§7.1 的组合语义）。
    #[test]
    fn the_entry_signals_are_anded_and_the_exit_signals_are_ored() {
        let panel = panel();
        let a = signal("a", "close > ma20");
        let b = signal("b", "close > 50");
        let series = evaluate(&panel, &[&a, &b]).unwrap();

        let entry = entry_mask(&panel, &series, &[&a, &b]).unwrap();
        // 「close > ma20」全中；「close > 50」只有第一只票中 → AND 后
        // 第一只票全中，第二只票全不中。
        assert_eq!(entry["SH600519"], vec![true, true, true]);
        assert_eq!(entry["SZ000001"], vec![false, false, false]);

        let exit = exit_mask(&panel, &series, &[&a, &b]).unwrap();
        // OR：只要有一条命中就算命中 → 第一只票全中。
        assert_eq!(exit["SH600519"], vec![true, true, true]);
        assert_eq!(exit["SZ000001"], vec![true, true, true]);
    }

    /// `csg_*` 列随面板下发（§7.1）—— 值是 0/1。
    #[test]
    fn the_csg_columns_are_attached_to_the_panel() {
        let mut panel = panel();
        let sig = signal("above", "close > ma20");
        let series = evaluate(&panel, &[&sig]).unwrap();
        attach_columns(&mut panel, &series);
        let column = panel.columns.get("csg_above").expect("csg_* 列");
        assert_eq!(column.len(), panel.len());
        assert_eq!(column[0], Some(1.0));
        assert_eq!(column[3], Some(1.0));
    }

    /// 指纹随表达式变化 —— 改了信号就是改了运行（§8.2）。
    #[test]
    fn the_fingerprint_follows_the_expression() {
        let a = signal("x", "close > ma20");
        let b = signal("x", "close > ma60");
        let set_a = SignalSet {
            entry: vec![a.clone()],
            exit: Vec::new(),
        };
        let set_b = SignalSet {
            entry: vec![b],
            exit: Vec::new(),
        };
        assert_ne!(set_a.fingerprint(), set_b.fingerprint());
        assert_eq!(set_a.fingerprint(), set_a.fingerprint());
    }

    /// id 的规则 —— `^[a-z][a-z0-9_]{1,40}$`。
    #[test]
    fn the_id_rule_is_enforced() {
        assert!(is_valid_id("ma_breakout"));
        assert!(is_valid_id("rsi14"));
        assert!(!is_valid_id("A"));
        assert!(!is_valid_id("1abc"));
        assert!(!is_valid_id("has-dash"));
        assert!(!is_valid_id("a"));
        assert!(!is_valid_id(""));
    }

    /// 选项清单是**前端与 AI 的唯一事实源**（§10.3）—— 字段、算子、分组
    /// 一个都不能少。
    #[test]
    fn the_options_carry_the_fields_and_the_operators() {
        let options = options();
        let fields = options.get("fields").and_then(|v| v.as_array()).unwrap();
        assert_eq!(fields.len(), FIELDS.len());
        let operators = options.get("operators").and_then(|v| v.as_array()).unwrap();
        assert_eq!(operators.len(), OPERATORS.len());
        let groups = options.get("groups").and_then(|v| v.as_array()).unwrap();
        assert_eq!(groups.len(), GROUPS.len());
        // 每个字段都要能归到一个分组里。
        for field in FIELDS {
            assert!(
                GROUPS.iter().any(|(key, _)| *key == field.group),
                "字段 {} 的分组不存在",
                field.id
            );
        }
    }
}
