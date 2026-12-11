//! 「因子 → 策略」（方案 §11.3）—— 由因子生成「单因子排名」策略的载体。
//!
//! ★ **映射只有一处**：方案里的 `entry_score / exit_score / top_rank` 是
//!   **TSP 的形状**（分数阈值闸）；本引擎的掩码是**布尔**的，打分在掩码
//!   **之后** —— 所以生成物里**没有**分数阈值：
//!
//!   | 方案的参数 | 本仓库的落点 |
//!   | :--- | :--- |
//!   | `top_rank=20` | **运行参数**（选股页的「显示条数」/ 回测的「最大持仓数」）—— 载体里**不写**，因为引擎的 META 不解析 `limit`，写进去就是「有字段但没生效」 |
//!   | `entry_score=70` | **无对应** —— 掩码是布尔的，「分数 ≥ 70」在掩码里表达不出来；排序与截断由打分内核 + 引擎的再平衡承担 |
//!   | `exit_score=40` | **无对应** —— 出场是布尔掩码；「跌出前 N」由引擎的 `rebalance` 语义承担（候选每天被截断到前 N） |
//!
//! ★ **不覆盖别人的文件**：slug 撞了就加序号（生成两次得到两个策略）——
//!   生成器写的是**用户的代码**，默默覆盖掉用户改过的策略是不可接受的。
//!
//! ★ **因子必须能被策略引擎物化**：策略侧的因子注册表与因子平台的目录
//!   **不是同一份**（平台有 `prev_close` / `vwap` / `mom_accel` 等策略侧
//!   没有的列）—— 生成一个跑不起来的策略比不生成更糟，所以这里**先验**。

use std::path::Path;

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::services::strategy::code::{save_code, SaveOutcome, SaveRequest};
use crate::services::strategy::types::ScoreDirection;

/// 策略 id 的最大长度（载体的 META.id 与文件名都要满足它）。
const MAX_ID_LEN: usize = 41;

/// 生成的策略的 slug 前缀。
const SLUG_PREFIX: &str = "f_";

/// The slug of the strategy generated from a factor.
///
/// ★ 因子 id 最长 41 字符，加上前缀会超 —— **截断**而不是报错：
///   因子 id 仍然完整地写在载体的 `REQUIRED_FEATURES` 与 `scoring` 里，
///   截断只影响策略的**名字**。
pub fn slug_for(factor_id: &str) -> String {
    let mut out = String::from(SLUG_PREFIX);
    out.push_str(factor_id);
    if out.len() > MAX_ID_LEN {
        out.truncate(MAX_ID_LEN);
        // 截断后可能留下一个尾部下划线 —— 去掉（id 不许以 _ 结尾）。
        while out.ends_with('_') {
            out.pop();
        }
    }
    out
}

/// A Python string literal for the given text.
fn quote(text: &str) -> String {
    // JSON 的字符串转义与 Python 的字面量兼容（引号、反斜杠、换行）。
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The carrier source of a generated strategy.
///
/// ★ **纯函数**：同样的输入产出同样的源码 ⇒ 同样的 sha256 ⇒ 可复现。
///
/// ★ `slug` 是**落盘的文件名**（不含 `.py`）—— 载体的 `META.id` 必须
///   与文件名一致（loader 的闸），所以撞名加序号之后要**重渲染**。
pub fn render(slug: &str, factor_id: &str, label: &str, direction: ScoreDirection) -> String {
    let id = quote(slug);
    let name = quote(&format!("因子排名策略 · {label}"));
    let description = quote(&format!(
        "按因子 {label}（{factor_id}）排序取前 N；N 由运行参数决定。因子算不出的行不入选。"
    ));
    // The cross-sectional rank: the best name gets rank 1.
    // high -> the largest value is the best -> descending rank;
    // low  -> the smallest value is the best -> ascending rank.
    let rank_descending = match direction {
        ScoreDirection::High => "True",
        ScoreDirection::Low => "False",
    };
    let direction = match direction {
        ScoreDirection::High => "high",
        ScoreDirection::Low => "low",
    };
    let factor = quote(factor_id);
    let raw = factor_id.to_string();

    TEMPLATE
        .replace("__ID__", &id)
        .replace("__NAME__", &name)
        .replace("__DESCRIPTION__", &description)
        .replace("__FACTOR_RAW__", &raw)
        .replace("__FACTOR__", &factor)
        .replace("__DIRECTION__", direction)
        .replace("__RANK_DESCENDING__", rank_descending)
}

/// The carrier template.
///
/// ★ 用**占位符**而不是 `format!`：Python 的字面量里全是 `{}`，
///   用 `format!` 得把它们全部转义 —— 少转义一个就是一个语法错误。
const TEMPLATE: &str = r#""""由因子 __FACTOR_RAW__ 生成的排名策略（方案 §11.3「因子 → 策略」）。

★ **系统生成** —— 映射只有一处（`services/strategy/generate.rs`）。
  直接改这个文件，下次生成会被覆盖；要改请改生成器。

★ 语义：**候选 = 该因子的截面前 N 名**（截面名次，日期是引擎给的列），
  **排序 = 该因子**（Rust 侧打分内核），**跌出前 N 就出场**。
  持仓数由回测的「最大持仓数」决定 —— 与参数的「取前几名」一致时
  组合最干净（不一致时多出来的持仓要等跌出前 N 才卖）。

★ 本引擎的掩码是**布尔**的，所以没有「分数 ≥ 70」那样的阈值闸 ——
  这里的闸是**名次**。
"""
import polars as pl

META: dict = {
    "id": __ID__,
    "name": __NAME__,
    "description": __DESCRIPTION__,
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "tags": ["因子生成"],
    "category": "custom",
    "params": [
        {
            "id": "top_rank",
            "label": "取前几名",
            "type": "int",
            "default": 20,
            "min": 1,
            "max": 200,
        }
    ],
    "scoring": {"__FACTOR_RAW__": 1.0},
    "scoring_directions": {"__FACTOR_RAW__": "__DIRECTION__"},
}

# 表达式后端：入口是 filter(df, params) -> pl.Expr。
EXECUTION_BACKEND = "polars_expr"

# 因子由 Rust 侧物化成列下发；策略只读列，不重算因子（§7.2）。
# date 是**引擎给的列**（面板是 date/symbol/<列>），截面名次按它分组。
REQUIRED_FEATURES = {"__FACTOR_RAW__"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：该因子的截面前 N 名。"""
    top = int(params.get("top_rank", 20))
    return pl.col(__FACTOR__).rank(descending=__RANK_DESCENDING__).over("date") <= top


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：跌出前 N 名。"""
    top = int(params.get("top_rank", 20))
    return pl.col(__FACTOR__).rank(descending=__RANK_DESCENDING__).over("date") > top
"#;

/// The factor's metadata the generator needs.
#[derive(Debug, Clone)]
pub struct FactorMeta {
    /// The factor's display name.
    pub label: String,
    /// The factor's direction — `None` means **unknown**（要用户来定）。
    pub direction: Option<ScoreDirection>,
}

/// Look a factor up — the builtin catalog first, then the user's own.
///
/// ★ 用户因子要**已激活**：没激活的因子方向是未知的，生成出来的策略
///   排不出名次。
pub async fn lookup_factor(db: &PgPool, user_id: Uuid, factor_id: &str) -> AppResult<FactorMeta> {
    if let Ok(spec) = crate::services::factor::registry::spec(factor_id) {
        return Ok(FactorMeta {
            label: spec.label.clone(),
            direction: match spec.direction {
                crate::services::factor::spec::FactorDirection::High => Some(ScoreDirection::High),
                crate::services::factor::spec::FactorDirection::Low => Some(ScoreDirection::Low),
                crate::services::factor::spec::FactorDirection::Unknown => None,
            },
        });
    }
    let Some(row) = crate::repositories::factor::get(db, user_id, factor_id).await? else {
        return Err(AppError::FactorUnknown(factor_id.to_string()));
    };
    let def = row.to_def();
    Ok(FactorMeta {
        label: def.label.clone(),
        direction: match def.direction.as_str() {
            "high" => Some(ScoreDirection::High),
            "low" => Some(ScoreDirection::Low),
            _ => None,
        },
    })
}

/// Whether the strategy engine can materialise the factor.
///
/// ★ 策略侧的因子注册表（`services/strategy/factors.rs`）与因子平台的
///   目录**不是同一份** —— 生成一个跑不起来的策略比不生成更糟。
pub fn engine_can_materialize(factor_id: &str) -> bool {
    crate::services::strategy::factors::is_known(factor_id)
}

/// Generate the carrier and save it (write / verify / roll back).
///
/// ★ **不覆盖**：slug 撞了就加序号。
pub async fn generate_and_save(
    db: &PgPool,
    strategy_dir: &Path,
    user_id: Uuid,
    factor_id: &str,
    label: &str,
    direction: ScoreDirection,
) -> AppResult<(SaveOutcome, String)> {
    let base = slug_for(factor_id);
    let slug = unique_slug(strategy_dir, &base);
    // The carrier is rendered with the **final** slug -- the loader
    // requires META.id to match the file name.
    let code = render(&slug, factor_id, label, direction);
    let request = SaveRequest {
        slug: slug.clone(),
        code,
        source: Some("custom".to_string()),
        params: None,
    };
    let outcome = save_code(db, strategy_dir, user_id, &request).await?;
    Ok((outcome, slug))
}

/// The first free slug under the given base.
fn unique_slug(strategy_dir: &Path, base: &str) -> String {
    let dir = strategy_dir.join("custom");
    let mut slug = base.to_string();
    let mut index = 2;
    while dir.join(format!("{slug}.py")).exists() {
        let suffix = format!("_{index}");
        let keep = MAX_ID_LEN.saturating_sub(suffix.len());
        let mut candidate = base.chars().take(keep).collect::<String>();
        while candidate.ends_with('_') {
            candidate.pop();
        }
        slug = format!("{candidate}{suffix}");
        index += 1;
        if index > 100 {
            break;
        }
    }
    slug
}

/// The run defaults the generated strategy is meant to run with.
///
/// ★ 它们是**运行参数**，不是载体的声明 —— 载体里写「有字段但没生效」的
///   参数是不行的（AGENTS.md §3 的同款纪律）。
pub fn run_defaults(top_rank: usize) -> Value {
    serde_json::json!({ "limit": top_rank, "max_holdings": top_rank })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::loader;
    use crate::services::strategy::types::StrategySource;

    /// ★ **生成的载体必须过闸** —— 过不了闸的策略等于没生成。
    #[test]
    fn the_generated_carrier_passes_the_loader() {
        let slug = slug_for("rsi14");
        let code = render(&slug, "rsi14", "RSI(14)", ScoreDirection::Low);
        let analysis = loader::analyze(&code, &slug, StrategySource::Custom)
            .expect("the generated carrier must pass the first gate");
        let def = &analysis.strategy.def;
        assert_eq!(def.id, slug);
        assert_eq!(def.scoring.get("rsi14"), Some(&1.0));
        assert_eq!(
            def.scoring_directions.get("rsi14"),
            Some(&ScoreDirection::Low)
        );
        assert!(
            def.required_features.contains("rsi14"),
            "因子必须在依赖列里: {:?}",
            def.required_features
        );
        assert!(analysis.strategy.entry_points.iter().any(|p| p == "filter"));
    }

    /// 同一个输入产出同一份源码 —— 同样的 sha256 ⇒ 可复现。
    #[test]
    fn the_render_is_deterministic() {
        let slug = slug_for("momentum20");
        let a = render(&slug, "momentum20", "20 日动量", ScoreDirection::High);
        let b = render(&slug, "momentum20", "20 日动量", ScoreDirection::High);
        assert_eq!(a, b);
        assert_ne!(
            a,
            render(&slug, "momentum20", "20 日动量", ScoreDirection::Low)
        );
    }

    /// slug 撞了要加序号 —— **不覆盖**用户改过的策略。
    #[test]
    fn a_taken_slug_gets_a_suffix() {
        let dir = std::env::temp_dir().join(format!("stock-pilot-generate-{}", std::process::id()));
        let custom = dir.join("custom");
        std::fs::create_dir_all(&custom).expect("mkdir");
        std::fs::write(custom.join("f_rsi14.py"), "x = 1").expect("write");
        assert_eq!(unique_slug(&dir, "f_rsi14"), "f_rsi14_2");
        std::fs::write(custom.join("f_rsi14_2.py"), "x = 1").expect("write");
        assert_eq!(unique_slug(&dir, "f_rsi14"), "f_rsi14_3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// slug 过长要截断 —— 载体的 `META.id` 与文件名都有长度上限。
    #[test]
    fn a_long_factor_id_is_truncated() {
        let long = "a".repeat(60);
        let slug = slug_for(&long);
        assert!(slug.len() <= MAX_ID_LEN, "slug 太长: {}", slug.len());
        assert!(slug.starts_with(SLUG_PREFIX));
        assert!(!slug.ends_with('_'));
    }

    /// 策略引擎必须能物化这个因子 —— 生成跑不起来的策略比不生成更糟。
    #[test]
    fn the_engine_can_materialize_the_builtin_factors() {
        assert!(engine_can_materialize("rsi14"));
        assert!(engine_can_materialize("ma20"));
        assert!(engine_can_materialize("momentum20"));
    }
}
