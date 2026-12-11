//! 因子物化 —— 在面板上求值因子列，并按**内容寻址键**缓存（方案 §6.7）。
//!
//! ★ 求值机制（实测 polars 0.49.1 的硬约束）：
//!
//!   1. `expr.rolling_*(..).over("symbol")` **不会**按 symbol 切窗口 ——
//!      polars 的窗口函数在**整张表**上算完再映射回分组，实测窗口会跨到
//!      上一只票（`ma` 在 b 的第一天算出了 2.5 而不是 3.0）。
//!   2. 唯一正确的按标的切窗口的办法是 **`group_by(symbol).agg(expr)`** ——
//!      聚合上下文会把表达式在**分组切片**上求值，再 `explode` 回逐行。
//!   3. 因此每一趟求值都必须把**当前所有列**重新聚合一遍（列与行一起
//!      置换，对齐才不会错位），一趟只能算同一 `scope` 的因子。
//!
//! 缓存键 = `sha(fingerprint(面板) + 因子 id + 因子版本)`：
//! 数据代次变了 → 键变 → 旧缓存自然失效（不需要手工清缓存）。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use polars::prelude::*;

use super::panel::Panel;
use super::registry::{self, FactorScope};
use super::FactorError;

/// 物化结果。
#[derive(Debug, Clone)]
pub struct Materialized {
    /// 带因子列的长表。
    pub df: DataFrame,
    /// 实际计算出来的因子 id（含依赖因子）。
    pub computed: Vec<String>,
    /// 内容寻址缓存键。
    pub cache_key: String,
}

/// 进程内缓存 —— 同一块面板的同一组因子只算一次。
///
/// ★ 方案 §6.7 要求「进程内 LRU + Redis 单列缓存」。**Redis 那半还没做**
///   （M2 剩余项）：键已经是内容寻址的，接上去只是把同一份数据换个地方放。
static CACHE: OnceLock<Mutex<HashMap<String, Arc<Materialized>>>> = OnceLock::new();

/// 进程内缓存的条目上限。
const CACHE_CAPACITY: usize = 8;

fn cache() -> &'static Mutex<HashMap<String, Arc<Materialized>>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The content-addressed cache key of a factor set on a panel.
pub fn cache_key(panel: &Panel, ids: &[String]) -> String {
    let mut hasher = DefaultHasher::new();
    panel.fingerprint().hash(&mut hasher);
    for id in ids {
        id.hash(&mut hasher);
        // 版本进键：定义改了、值没变也必须重算。
        let version = registry::resolve(id)
            .map(|r| r.def.id.to_string())
            .unwrap_or_default();
        version.hash(&mut hasher);
        let params = registry::resolve(id)
            .map(|r| format!("{:?}", r.params.as_map()))
            .unwrap_or_default();
        params.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// Materialize the requested factors on the panel.
pub fn materialize(panel: &Panel, ids: &[String]) -> Result<Materialized, FactorError> {
    let key = cache_key(panel, ids);
    if let Some(hit) = cache().lock().ok().and_then(|c| c.get(&key).cloned()) {
        return Ok((*hit).clone());
    }

    let plan = registry::plan(ids)?;
    let (df, computed) = run_plan(panel, &plan)?;
    let out = Materialized {
        df,
        computed,
        cache_key: key.clone(),
    };

    if let Ok(mut c) = cache().lock() {
        if c.len() >= CACHE_CAPACITY {
            // 容量到了就清空 —— 面板缓存的键是内容寻址的，
            // 丢掉的条目下次会重算，代价只是时间。
            c.clear();
        }
        c.insert(key, Arc::new(out.clone()));
    }
    Ok(out)
}

/// Execute the evaluation plan.
fn run_plan(
    panel: &Panel,
    plan: &registry::EvalPlan,
) -> Result<(DataFrame, Vec<String>), FactorError> {
    let mut df = panel.df().clone();
    let mut current: Vec<String> = df
        .get_columns()
        .iter()
        .map(|c| c.name().to_string())
        .collect();
    let mut computed: Vec<String> = Vec::new();

    for pass in &plan.passes {
        let key = match pass.scope {
            FactorScope::BySymbol => "symbol",
            FactorScope::ByDate => "date",
        };

        // 分组键本身不进 agg（它由 group_by 保留），其余列全部重新聚合。
        let carry: Vec<String> = current
            .iter()
            .filter(|c| c.as_str() != key)
            .cloned()
            .collect();
        let mut agg_exprs: Vec<Expr> = carry.iter().map(|c| col(c.as_str())).collect();
        let mut new_columns: Vec<String> = Vec::new();
        for id in &pass.factors {
            let resolved =
                registry::resolve(id).ok_or_else(|| FactorError::Unknown { id: id.clone() })?;
            agg_exprs.push(resolved.expr().alias(id.clone()));
            new_columns.push(id.clone());
        }

        let mut explode_cols: Vec<String> = carry.clone();
        explode_cols.extend(new_columns.iter().cloned());

        df = df
            .lazy()
            .group_by([key])
            .agg(agg_exprs)
            .explode(explode_cols)
            .collect()
            .map_err(|e| FactorError::UnsupportedFormula {
                id: pass.factors.join(","),
                reason: format!("求值失败: {e}"),
            })?;

        for id in &new_columns {
            if !current.contains(id) {
                current.push(id.clone());
            }
            computed.push(id.clone());
        }
    }

    // 统一按 (symbol, date) 排序：每一趟 group_by 都会把行按分组重排，
    // 最后排一次既保证输出顺序确定，也让调用方能直接对齐原始面板。
    df = df
        .lazy()
        .sort(["symbol", "date"], SortMultipleOptions::default())
        .collect()
        .map_err(|e| FactorError::UnsupportedFormula {
            id: "panel".to_string(),
            reason: format!("排序失败: {e}"),
        })?;

    Ok((df, computed))
}

/// 在面板上求值一条**已编译的表达式**（用户因子走这条路）。
///
/// 与内置因子走同一套机制：`group_by(scope 的键).agg(...)` + `explode`，
/// 再按 `(symbol, date)` 排回去（§18.2 的实测约束）。
pub fn materialize_compiled(
    panel: &Panel,
    compiled: &super::super::expr::CompiledExpr,
    alias: &str,
) -> Result<DataFrame, FactorError> {
    let key = match compiled.scope {
        crate::services::expr::Scope::ByDate => "date",
        _ => "symbol",
    };
    let df = panel.df().clone();
    let carry: Vec<String> = df
        .get_columns()
        .iter()
        .map(|c| c.name().to_string())
        .filter(|c| c.as_str() != key)
        .collect();

    let mut agg_exprs: Vec<Expr> = carry.iter().map(|c| col(c.as_str())).collect();
    agg_exprs.push(compiled.expr.clone().alias(alias.to_string()));

    let mut explode_cols: Vec<String> = carry;
    explode_cols.push(alias.to_string());

    let out = df
        .lazy()
        .group_by([key])
        .agg(agg_exprs)
        .explode(explode_cols)
        .sort(["symbol", "date"], SortMultipleOptions::default())
        .collect()
        .map_err(|e| FactorError::UnsupportedFormula {
            id: alias.to_string(),
            reason: format!("求值失败: {e}"),
        })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::factor::panel::PanelRow;
    use chrono::NaiveDate;
    use std::collections::BTreeMap;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    /// Two instruments, five days each.
    ///
    /// `AAA` closes 1..5, `BBB` closes 10..50 — deliberately far apart so a
    /// window that leaks across instruments is obvious.
    fn panel() -> Panel {
        let mut rows: Vec<PanelRow> = Vec::new();
        for (code, base) in [("AAA", 1.0_f64), ("BBB", 10.0_f64)] {
            for i in 0..5_u32 {
                let close = base * (i as f64 + 1.0);
                rows.push(PanelRow {
                    code: code.to_string(),
                    trade_date: d(i + 1),
                    open: Some(close),
                    high: Some(close),
                    low: Some(close),
                    close: Some(close),
                    volume: Some(100.0),
                    amount: Some(close * 100.0 * 100.0),
                    prev_close: Some(if i == 0 { close } else { base * i as f64 }),
                    change_pct: Some(0.0),
                    turnover_pct: Some(1.0),
                    limit_up: Some(false),
                    consecutive_limit_ups: Some(0),
                    pe_ttm: Some(10.0),
                    pb: Some(1.0),
                    total_shares: Some(1000.0),
                    float_shares: Some(800.0),
                });
            }
        }
        Panel::from_rows(&rows, BTreeMap::new()).unwrap()
    }

    fn column(df: &DataFrame, name: &str) -> Vec<Option<f64>> {
        df.column(name)
            .unwrap()
            .f64()
            .unwrap()
            .into_iter()
            .collect()
    }

    #[test]
    fn the_rolling_window_never_crosses_instruments() {
        let panel = panel();
        let out = materialize(&panel, &["ma3".to_string()]).unwrap();
        let ma = column(&out.df, "ma3");
        assert_eq!(ma.len(), 10);
        // AAA: 1, 1.5, 2, 3, 4
        assert!((ma[0].unwrap() - 1.0).abs() < 1e-9);
        assert!((ma[1].unwrap() - 1.5).abs() < 1e-9);
        assert!((ma[2].unwrap() - 2.0).abs() < 1e-9);
        assert!((ma[3].unwrap() - 3.0).abs() < 1e-9);
        assert!((ma[4].unwrap() - 4.0).abs() < 1e-9);
        // BBB: 10, 15, 20, 30, 40 —— **不能**是 5,10,15 那种跨票的值。
        assert!((ma[5].unwrap() - 10.0).abs() < 1e-9);
        assert!((ma[6].unwrap() - 15.0).abs() < 1e-9);
        assert!((ma[7].unwrap() - 20.0).abs() < 1e-9);
        assert!((ma[8].unwrap() - 30.0).abs() < 1e-9);
        assert!((ma[9].unwrap() - 40.0).abs() < 1e-9);
    }

    #[test]
    fn the_shift_window_never_crosses_instruments() {
        let panel = panel();
        let out = materialize(&panel, &["momentum2".to_string()]).unwrap();
        let mom = column(&out.df, "momentum2");
        // AAA: close/close[i-2] - 1 → 前两根是 null。
        assert!(mom[0].is_none());
        assert!(mom[1].is_none());
        assert!((mom[2].unwrap() - 2.0).abs() < 1e-9);
        assert!((mom[3].unwrap() - 1.0).abs() < 1e-9);
        assert!((mom[4].unwrap() - (5.0 / 3.0 - 1.0)).abs() < 1e-9);
        // BBB 的第一根必须是 null（不能取到 AAA 的收盘）。
        assert!(mom[5].is_none());
        assert!(mom[6].is_none());
        assert!((mom[7].unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn the_rows_keep_their_original_order() {
        let panel = panel();
        let out = materialize(&panel, &["ma3".to_string()]).unwrap();
        let symbols: Vec<String> = out
            .df
            .column("symbol")
            .unwrap()
            .str()
            .unwrap()
            .into_iter()
            .map(|s| s.unwrap().to_string())
            .collect();
        assert_eq!(
            symbols,
            vec!["AAA", "AAA", "AAA", "AAA", "AAA", "BBB", "BBB", "BBB", "BBB", "BBB"]
        );
    }

    #[test]
    fn a_factor_built_on_another_factor_gets_its_dependency_materialized() {
        let panel = panel();
        let out = materialize(&panel, &["mom_accel_20_60".to_string()]).unwrap();
        // 依赖因子也在结果里。
        assert!(out.computed.contains(&"momentum_20".to_string()));
        assert!(out.computed.contains(&"momentum_60".to_string()));
        assert!(out.computed.contains(&"mom_accel_20_60".to_string()));
        assert!(out.df.column("mom_accel_20_60").is_ok());
    }

    #[test]
    fn a_user_expression_is_evaluated_on_the_panel_without_crossing_instruments() {
        let panel = panel();
        let ctx = super::super::compile_context(false);
        let outcome = crate::services::expr::compile("rolling_mean(close, 2)", &ctx);
        assert!(outcome.ok(), "编译失败: {:?}", outcome.errors);
        let compiled = outcome.compiled.unwrap();
        let out = materialize_compiled(&panel, &compiled, "uf_test").unwrap();
        let ma = column(&out, "uf_test");
        // AAA: 1, 1.5 —— BBB 的第一根必须是 10（不是跨票的 6）。
        assert!((ma[0].unwrap() - 1.0).abs() < 1e-9);
        assert!((ma[1].unwrap() - 1.5).abs() < 1e-9);
        assert!((ma[5].unwrap() - 10.0).abs() < 1e-9);
        assert!((ma[6].unwrap() - 15.0).abs() < 1e-9);
    }

    #[test]
    fn the_cache_key_changes_with_the_factor_set() {
        let panel = panel();
        let a = cache_key(&panel, &["ma3".to_string()]);
        let b = cache_key(&panel, &["ma5".to_string()]);
        let c = cache_key(&panel, &["ma3".to_string(), "rsi14".to_string()]);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(a, cache_key(&panel, &["ma3".to_string()]));
    }
}
