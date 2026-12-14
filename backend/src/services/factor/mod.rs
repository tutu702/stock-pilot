//! 因子平台（方案 §6）—— 契约、内置目录、面板与物化。
//!
//! 分层：`spec`（契约）→ `registry`（目录与求值计划）→ `panel`（长表面板）
//! → `materialize`（求值与缓存）。**这一层不碰 SQL**（面板的装载在
//! `panel::load` 里，但那只是读 `daily_bars` / `daily_metrics`）。

pub mod cache;
pub mod consistency;
pub mod materialize;
pub mod panel;
pub mod registry;
pub mod report;
pub mod spec;
pub mod stats;
pub mod store;
pub mod task;
pub mod validate;

pub use spec::{FactorError, FactorSpec};

use std::collections::BTreeSet;

use crate::services::expr::CompileContext;

/// 表达式编译上下文 —— 「哪些列/因子可用」的外部事实。
///
/// * `columns` = 面板的底层列（`BASE_COLUMNS` 去掉 `symbol` / `date`）；
/// * `factors` = 注册表里**已 Active** 的因子 id；
/// * `pit_columns` = 公告日口径的列（财务、市值）—— 多日表达式里禁用。
pub fn compile_context(multi_day: bool) -> CompileContext {
    compile_context_with(multi_day, &BTreeSet::new())
}

/// 带用户因子的编译上下文 —— 用户因子之间可以互相引用。
pub fn compile_context_with(multi_day: bool, user_factors: &BTreeSet<String>) -> CompileContext {
    let columns: BTreeSet<String> = panel::BASE_COLUMNS
        .iter()
        .filter(|c| **c != "symbol" && **c != "date")
        .map(|c| c.to_string())
        .collect();
    let factors: BTreeSet<String> = registry::catalog().into_iter().map(|s| s.id).collect();
    let pit_columns: BTreeSet<String> = ["pe_ttm", "pb", "market_cap", "float_cap"]
        .into_iter()
        .map(|c| c.to_string())
        .collect();

    let mut factors = factors;
    factors.extend(user_factors.iter().cloned());

    CompileContext {
        all_columns: columns.clone(),
        columns,
        factors,
        pit_columns,
        self_id: None,
        multi_day,
    }
}
