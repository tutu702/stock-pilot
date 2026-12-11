//! 信号定义的数据契约（方案 §7.1）。
//!
//! ★ 信号是**系统级资产**：它是 §6.4 的 Polars 表达式文本，**不是用户代码**。
//!   内置信号是**文件**（`data/signals/builtin/*.json`），对所有用户可见；
//!   用户信号落 `signal_defs` 表，`(user_id, signal_id)` 唯一 —— 同名信号
//!   在不同用户下互不可见。
//!
//! ★ 信号的 **id 就是它在面板里的列名**：`csg_{id}`。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 信号的用途 —— 入场 / 出场 / 两者。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignalKind {
    Entry,
    Exit,
    Both,
}

impl SignalKind {
    /// The wire form.
    pub fn as_str(&self) -> &'static str {
        match self {
            SignalKind::Entry => "entry",
            SignalKind::Exit => "exit",
            SignalKind::Both => "both",
        }
    }

    /// Parse the wire form —— **非法值返回 None**（调用方报 400，不静默降级）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "entry" => Some(SignalKind::Entry),
            "exit" => Some(SignalKind::Exit),
            "both" => Some(SignalKind::Both),
            _ => None,
        }
    }

    /// 该用途是否覆盖某个方向。
    ///
    /// ★ 策略把信号放进 `ENTRY_SIGNALS` 还是 `EXIT_SIGNALS` 决定它**怎么用**；
    ///   `kind` 只是这条信号**打算**用在哪 —— 两者冲突时报错，不静默忽略。
    pub fn covers(&self, want: SignalKind) -> bool {
        matches!(self, SignalKind::Both) || *self == want
    }
}

/// 一条信号定义（内置与用户同形，只是 `source` 不同）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalDef {
    /// 信号 id —— 同时是面板里的列名 `csg_{id}`。
    pub id: String,
    /// 显示名。
    pub name: String,
    /// 用途。
    pub kind: SignalKind,
    /// 是否启用。
    ///
    /// ★ 停用的信号**不能**被策略引用 —— 引用一条停用信号等于悄悄
    ///   少了一个条件，结果不可信（§7.2「拒绝而非降级」）。
    pub enabled: bool,
    /// Polars 表达式文本（§6.4）—— 求值结果是布尔。
    pub expression: String,
    /// `builtin` / `custom`。
    pub source: String,
    /// 是否已归档。
    pub archived: bool,
    /// 归属人 —— 内置信号恒为 `None`。
    pub user_id: Option<Uuid>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// 新建 / 更新信号的请求体。
#[derive(Debug, Clone, Deserialize)]
pub struct SignalInput {
    /// 信号 id —— 新建时必填；更新时以路径里的 id 为准（改 id 等于换一条信号）。
    #[serde(default)]
    pub id: Option<String>,
    /// 显示名。
    pub name: String,
    /// 用途 —— 缺省 `both`。
    #[serde(default)]
    pub kind: Option<String>,
    /// 是否启用 —— 缺省 `true`。
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Polars 表达式文本。
    pub expression: String,
}
