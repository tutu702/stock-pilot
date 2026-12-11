//! 因子契约 —— `FactorSpec` 及其枚举（方案 §6.2）。
//!
//! 语义与 TSP 的 `registry.py` 对齐，但**删掉了本项目没有消费方的占位
//! 字段**（`incremental_safe` / `null_policy` / `stability`）。
//!
//! ★ `direction` 默认 `Unknown`：**不靠人工断言**方向，而是以最近一次
//!   检验的 IC 符号为准（§6.2）。方向未知的因子不许进入 `scoring`
//!   （错误码 `factor.direction_unknown`）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// 用户因子的 id 前缀。
pub const USER_PREFIX: &str = "uf_";
/// 复合因子的 id 前缀。
pub const COMPOSITE_PREFIX: &str = "cf_";

/// 因子的类别。
///
/// `Base` 是**直接对应底层列**的因子（`close` / `amount`），`Virtual` 是
/// 由其它因子或列算出来的（`rsi14` / `ma_bias20`）。内置目录里只有这两
/// 类；用户因子一律 `Custom`，复合因子是 `Composite`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorKind {
    Base,
    Virtual,
    Composite,
    Custom,
}

/// 因子的取值类型。
///
/// 布尔列是表达式里 `&` / `|` / `~` 的前提 —— 数值与布尔**不能混着
/// 比大小**，所以 dtype 是契约的一部分，不是元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorDType {
    Number,
    Boolean,
}

/// 因子方向 —— 越大越好 / 越小越好 / 未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorDirection {
    High,
    Low,
    Unknown,
}

impl FactorDirection {
    /// The wire form.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Low => "low",
            Self::Unknown => "unknown",
        }
    }

    /// Parse the wire form.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "high" => Some(Self::High),
            "low" => Some(Self::Low),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// 因子的单位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorUnit {
    Ratio,
    Percent,
    Price,
    Volume,
    Amount,
    Score,
    None,
}

/// Point-in-time 口径。
///
/// `Announce` 的因子（财务、股本）**带公告日生效** —— 用当前值回填历史
/// 就是未来函数，所以这类因子禁止进历史面板多日帧（§6.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PitPolicy {
    None,
    Announce,
}

/// 因子状态（仅用户因子）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorStatus {
    Draft,
    Active,
    Watch,
    Retired,
}

/// 展示分组（沿用 TSP 的分类学，§6.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorGroup {
    Momentum,
    MaBias,
    Oscillator,
    Trend,
    Volatility,
    VolumePrice,
    PricePosition,
    ReturnPattern,
    Liquidity,
    LimitUpGenetics,
    Fundamental,
    Size,
    Custom,
}

impl FactorGroup {
    /// The wire form — the value stored in the API payload.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Momentum => "momentum",
            Self::MaBias => "ma_bias",
            Self::Oscillator => "oscillator",
            Self::Trend => "trend",
            Self::Volatility => "volatility",
            Self::VolumePrice => "volume_price",
            Self::PricePosition => "price_position",
            Self::ReturnPattern => "return_pattern",
            Self::Liquidity => "liquidity",
            Self::LimitUpGenetics => "limit_up_genetics",
            Self::Fundamental => "fundamental",
            Self::Size => "size",
            Self::Custom => "custom",
        }
    }

    /// The Chinese display label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Momentum => "动量",
            Self::MaBias => "均线偏离",
            Self::Oscillator => "超买超卖",
            Self::Trend => "趋势",
            Self::Volatility => "波动率",
            Self::VolumePrice => "量价",
            Self::PricePosition => "价格位置",
            Self::ReturnPattern => "收益形态",
            Self::Liquidity => "流动性",
            Self::LimitUpGenetics => "涨停基因",
            Self::Fundamental => "财务",
            Self::Size => "规模",
            Self::Custom => "自定义",
        }
    }
}

/// 可用的资产类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    Stock,
    Etf,
    Index,
}

/// 复合因子的一个成员。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompositeComponent {
    /// The member factor id.
    pub factor_id: String,
    /// The weight — the members are z-scored before weighting.
    pub weight: f64,
}

/// 因子的公式 —— 三种形态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Formula {
    /// 内置因子：注册表里的键 + 参数（`rsi` + `period=14`）。
    Builtin {
        key: String,
        #[serde(default)]
        params: BTreeMap<String, f64>,
    },
    /// 用户公式 —— Polars 表达式文本（§6.4 的受限子集）。
    ///
    /// ★ M2 阶段**还没有编译器**（编译器是 M3 的交付项），所以这里
    ///   出现 `Polars` 公式时必须**显式报错**，不能静默当空值处理。
    Polars { text: String },
    /// 复合因子：成员 z 分后的加权和。
    Composite { components: Vec<CompositeComponent> },
}

/// 一个因子的完整契约。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactorSpec {
    /// `^[a-z][a-z0-9_]{1,40}$`；用户因子前缀 `uf_`，复合因子 `cf_`。
    pub id: String,
    /// 中文显示名。
    pub label: String,
    /// 展示分组。
    pub group: FactorGroup,
    /// 类别。
    pub kind: FactorKind,
    /// 取值类型。
    pub dtype: FactorDType,
    /// 版本 —— 同 id 重复注册且版本未提升 → 拒绝（fail-closed）。
    pub version: u32,
    /// 公式。
    pub formula: Formula,
    /// 依赖的底层列与因子 id（注册期推导）。
    pub dependencies: BTreeSet<String>,
    /// 方向。
    pub direction: FactorDirection,
    /// 单位。
    pub unit: FactorUnit,
    /// 预热根数 —— 沿依赖链累加。
    pub warmup_bars: u16,
    /// PIT 口径。
    pub pit: PitPolicy,
    /// 适用的资产类别。
    pub asset_types: BTreeSet<AssetType>,
    /// 状态（仅用户因子有意义）。
    pub status: FactorStatus,
    /// 标签。
    pub tags: Vec<String>,
}

/// 因子契约的错误。
#[derive(Debug, Clone, PartialEq)]
pub enum FactorError {
    /// id 不合法。
    InvalidId { id: String },
    /// 因子不存在。
    Unknown { id: String },
    /// 依赖成环。
    Cyclic { ids: Vec<String> },
    /// 公式形态当前不支持（M3 才有编译器）。
    UnsupportedFormula { id: String, reason: String },
    /// 方向未知，不许进入打分。
    DirectionUnknown { id: String },
}

impl std::fmt::Display for FactorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId { id } => write!(
                f,
                "因子 id 不合法: {id}(只允许小写字母开头的小写字母/数字/下划线)"
            ),
            Self::Unknown { id } => write!(f, "未知因子: {id}"),
            Self::Cyclic { ids } => write!(f, "因子依赖成环: {}", ids.join(" -> ")),
            Self::UnsupportedFormula { id, reason } => {
                write!(f, "因子 {id} 的公式暂不支持: {reason}")
            }
            Self::DirectionUnknown { id } => write!(f, "因子 {id} 的方向未知,不能进入打分"),
        }
    }
}

impl std::error::Error for FactorError {}

impl FactorSpec {
    /// Whether the id is well formed.
    pub fn is_valid_id(id: &str) -> bool {
        let mut chars = id.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_lowercase() {
            return false;
        }
        if id.len() < 2 || id.len() > 41 {
            return false;
        }
        id.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }

    /// Validate the spec itself (not its dependencies).
    pub fn validate(&self) -> Result<(), FactorError> {
        if !Self::is_valid_id(&self.id) {
            return Err(FactorError::InvalidId {
                id: self.id.clone(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_follow_the_documented_shape() {
        assert!(FactorSpec::is_valid_id("rsi14"));
        assert!(FactorSpec::is_valid_id("vol_ratio_5_20"));
        assert!(FactorSpec::is_valid_id("uf_my_factor"));
        assert!(!FactorSpec::is_valid_id("Rsi14"));
        assert!(!FactorSpec::is_valid_id("1rsi"));
        assert!(!FactorSpec::is_valid_id("r"));
        assert!(!FactorSpec::is_valid_id("rsi-14"));
        assert!(!FactorSpec::is_valid_id(""));
    }

    #[test]
    fn the_direction_wire_form_round_trips() {
        for dir in [
            FactorDirection::High,
            FactorDirection::Low,
            FactorDirection::Unknown,
        ] {
            assert_eq!(FactorDirection::parse(dir.as_str()), Some(dir));
        }
        assert_eq!(FactorDirection::parse("HIGH"), None);
    }
}
