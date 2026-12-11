//! 表达式错误 —— `ExprError` 与 16 个错误码（方案 §6.4.5）。
//!
//! ★ **永不 panic、永不 `?` 抛出**：编译器的返回类型是
//!   `CompileOutcome { expr: Option<Expr>, errors: Vec<ExprError> }`，
//!   错误带 `position` / `len` —— 前端凭位置高亮到字符。
//!
//! ★ 这套码表**只覆盖 Rust 侧的三类文本**（因子公式 / 信号库 / overlay）。
//!   策略 `.py` 的错误来自 Python 运行时，走结构化 traceback 回传，
//!   **不复用 E 码**（§6.4.5 末尾）。

use serde::{Deserialize, Serialize};

/// 表达式错误码。
///
/// ★ 线上形态是 **`E001` … `E016`**（前端按这个字符串分支），所以序列化
///   手写成 E 码而不是枚举名的 snake_case。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExprErrorCode {
    /// 未知列 / 标识符。
    UnknownIdentifier,
    /// 未知函数或方法。
    UnknownFunction,
    /// 参数类型 / 常量非法。
    InvalidArgument,
    /// 窗口越界（`n ∈ [2,512]`；`shift`/`diff` 的 `n ≥ 0`）。
    WindowOutOfRange,
    /// 负滞后 = 未来函数。
    NegativeLag,
    /// 嵌套深度 > 12。
    DepthExceeded,
    /// token 数 > 200。
    TooManyTokens,
    /// 静态除零（分母是常量 0）。
    DivisionByZero,
    /// 类型不合法（布尔/数值混用；`when` 条件非布尔）。
    InvalidType,
    /// 滚动窗口内嵌滚动 / 截面算子嵌在窗口内 / 两种 scope 混用。
    NestedWindow,
    /// 引用非 Active 因子 / 依赖自环。
    InvalidDependency,
    /// 缺依赖列。
    MissingColumn,
    /// 财务/快照类 PIT 列出现在多日表达式。
    PitViolation,
    /// 语法错误。
    SyntaxError,
    /// 常量表达式（不引用任何列）。
    ConstantExpression,
    /// 参数占位符未解析 / 替换后类型不匹配。
    UnresolvedParameter,
}

impl Serialize for ExprErrorCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ExprErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        ALL_CODES
            .iter()
            .find(|(code, _)| *code == raw)
            .map(|(_, code)| *code)
            .ok_or_else(|| serde::de::Error::custom(format!("未知的表达式错误码: {raw}")))
    }
}

/// 全部错误码 —— 序列化反查表。
const ALL_CODES: &[(&str, ExprErrorCode)] = &[
    ("E001", ExprErrorCode::UnknownIdentifier),
    ("E002", ExprErrorCode::UnknownFunction),
    ("E003", ExprErrorCode::InvalidArgument),
    ("E004", ExprErrorCode::WindowOutOfRange),
    ("E005", ExprErrorCode::NegativeLag),
    ("E006", ExprErrorCode::DepthExceeded),
    ("E007", ExprErrorCode::TooManyTokens),
    ("E008", ExprErrorCode::DivisionByZero),
    ("E009", ExprErrorCode::InvalidType),
    ("E010", ExprErrorCode::NestedWindow),
    ("E011", ExprErrorCode::InvalidDependency),
    ("E012", ExprErrorCode::MissingColumn),
    ("E013", ExprErrorCode::PitViolation),
    ("E014", ExprErrorCode::SyntaxError),
    ("E015", ExprErrorCode::ConstantExpression),
    ("E016", ExprErrorCode::UnresolvedParameter),
];

impl ExprErrorCode {
    /// The wire form — `E001` … `E016`。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UnknownIdentifier => "E001",
            Self::UnknownFunction => "E002",
            Self::InvalidArgument => "E003",
            Self::WindowOutOfRange => "E004",
            Self::NegativeLag => "E005",
            Self::DepthExceeded => "E006",
            Self::TooManyTokens => "E007",
            Self::DivisionByZero => "E008",
            Self::InvalidType => "E009",
            Self::NestedWindow => "E010",
            Self::InvalidDependency => "E011",
            Self::MissingColumn => "E012",
            Self::PitViolation => "E013",
            Self::SyntaxError => "E014",
            Self::ConstantExpression => "E015",
            Self::UnresolvedParameter => "E016",
        }
    }

    /// A short Chinese explanation — the default message of the code.
    pub fn default_message(&self) -> &'static str {
        match self {
            Self::UnknownIdentifier => "未知的列或标识符",
            Self::UnknownFunction => "未知的函数或方法",
            Self::InvalidArgument => "参数类型或常量不合法",
            Self::WindowOutOfRange => "窗口长度越界(允许 2..=512)",
            Self::NegativeLag => "负滞后是未来函数,不允许",
            Self::DepthExceeded => "表达式嵌套层级过深(上限 12)",
            Self::TooManyTokens => "表达式 token 数过多(上限 200)",
            Self::DivisionByZero => "除数为常量 0",
            Self::InvalidType => "类型不合法(布尔与数值不能混用)",
            Self::NestedWindow => "不允许嵌套窗口或混用时序/截面算子",
            Self::InvalidDependency => "引用的因子不可用(非 Active 或依赖自环)",
            Self::MissingColumn => "缺少依赖的底层列",
            Self::PitViolation => "公告日口径的列不能出现在多日表达式里",
            Self::SyntaxError => "语法错误",
            Self::ConstantExpression => "表达式不引用任何列,是常量表达式",
            Self::UnresolvedParameter => "参数占位符未解析",
        }
    }
}

/// 一条表达式错误。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExprError {
    /// The error code.
    pub code: ExprErrorCode,
    /// The human-readable message.
    pub message: String,
    /// The byte offset of the offending token in the source text.
    pub position: usize,
    /// The length of the offending token in bytes.
    pub len: usize,
}

impl ExprError {
    /// Build an error with the code's default message.
    pub fn new(code: ExprErrorCode, position: usize, len: usize) -> Self {
        Self {
            message: code.default_message().to_string(),
            code,
            position,
            len,
        }
    }

    /// Build an error with a custom message.
    pub fn with_message(
        code: ExprErrorCode,
        message: impl Into<String>,
        position: usize,
        len: usize,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            position,
            len,
        }
    }
}

impl std::fmt::Display for ExprError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] {} (位置 {})",
            self.code.as_str(),
            self.message,
            self.position
        )
    }
}

impl std::error::Error for ExprError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_table_is_stable() {
        // 码表是契约：顺序即 E 编号，不许重排。
        let expected = [
            (ExprErrorCode::UnknownIdentifier, "E001"),
            (ExprErrorCode::UnknownFunction, "E002"),
            (ExprErrorCode::InvalidArgument, "E003"),
            (ExprErrorCode::WindowOutOfRange, "E004"),
            (ExprErrorCode::NegativeLag, "E005"),
            (ExprErrorCode::DepthExceeded, "E006"),
            (ExprErrorCode::TooManyTokens, "E007"),
            (ExprErrorCode::DivisionByZero, "E008"),
            (ExprErrorCode::InvalidType, "E009"),
            (ExprErrorCode::NestedWindow, "E010"),
            (ExprErrorCode::InvalidDependency, "E011"),
            (ExprErrorCode::MissingColumn, "E012"),
            (ExprErrorCode::PitViolation, "E013"),
            (ExprErrorCode::SyntaxError, "E014"),
            (ExprErrorCode::ConstantExpression, "E015"),
            (ExprErrorCode::UnresolvedParameter, "E016"),
        ];
        assert_eq!(expected.len(), 16);
        for (code, text) in expected {
            assert_eq!(code.as_str(), text);
            assert!(!code.default_message().is_empty());
        }
    }
}
