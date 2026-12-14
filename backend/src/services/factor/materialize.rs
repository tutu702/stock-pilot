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
//! 缓存键 = **内容寻址**（方案 §6.7）：
//! 数据代次变了 → 键变 → 旧缓存自然失效（不需要手工清缓存）。
//!
//! ★ **两层缓存**（§6.7）：进程内（字节预算的 LRU）+ **Redis 单列**
//!   （`factor:column:{fp}`，TTL 24h，跨进程共享）。Redis 那层是
//!   **fail-open** 的：读不到 / 写不进 ⇒ 现算，**绝不**因此 5xx。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use polars::prelude::*;
use redis::aio::ConnectionManager;
use sha2::{Digest, Sha256};

use super::cache;
use super::panel::Panel;
use super::registry::{self, FactorScope};
use super::spec::FactorKind;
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

impl Materialized {
    /// 粗略的内存占用（字节）—— 进程内 LRU 的淘汰依据。
    ///
    /// ★ 只是**估算**（列数 × 行数 × 8 字节）：polars 的列有额外的
    ///   Arrow 缓冲与 validity 位图，真实占用略高。宁可高估一点 —
    ///   低估会让缓存撑爆进程内存。
    fn bytes(&self) -> usize {
        self.df.height() * self.df.get_columns().len().max(1) * 8
    }
}

/// 进程内缓存 —— 同一块面板的同一组因子只算一次。
///
/// ★ 方案 §6.7 要求「进程内 LRU，**256MB 上限**」—— 所以上限是**字节**
///   不是条目数：一块 260 万行的面板 ≈ 200MB，8 条目就撑爆了。
static CACHE: OnceLock<Mutex<PanelCache>> = OnceLock::new();

/// 进程内缓存的字节预算（默认 256MB，§9.4 的 `FACTOR_CACHE_MB`）。
static CACHE_BUDGET_BYTES: AtomicUsize = AtomicUsize::new(256 * 1024 * 1024);

/// 进程内 LRU —— 按字节预算淘汰（不是按条目数）。
#[derive(Debug, Default)]
struct PanelCache {
    entries: HashMap<String, Arc<Materialized>>,
    /// 插入顺序 —— 队首是最老的（LRU 靠它）。
    order: Vec<String>,
    bytes: usize,
}

impl PanelCache {
    fn get(&self, key: &str) -> Option<Arc<Materialized>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, value: Arc<Materialized>) {
        let size = value.bytes();
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
            self.order.retain(|k| k != &key);
        }
        self.entries.insert(key.clone(), value);
        self.order.push(key);
        self.bytes = self.bytes.saturating_add(size);
        self.evict();
    }

    /// 超出预算就淘汰**最老**的条目（丢掉的条目下次重算，代价只是时间）。
    fn evict(&mut self) {
        let budget = CACHE_BUDGET_BYTES.load(Ordering::Relaxed);
        while self.bytes > budget && !self.order.is_empty() {
            let oldest = self.order.remove(0);
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.bytes());
            }
        }
    }
}

fn cache() -> &'static Mutex<PanelCache> {
    CACHE.get_or_init(|| Mutex::new(PanelCache::default()))
}

/// 设置进程内缓存的字节预算（§9.4 的 `FACTOR_CACHE_MB`）。
///
/// ★ 由 `main.rs` 在加载配置后调用一次；不设置就用 256MB 默认值。
pub fn set_cache_budget(bytes: usize) {
    CACHE_BUDGET_BYTES.store(bytes.max(1), Ordering::Relaxed);
    if let Ok(mut c) = cache().lock() {
        c.evict();
    }
}

/// The content-addressed cache key of a factor set on a panel.
///
/// ★ **行身份进键**（`Panel::fingerprint` 里已经含了）：旧版只哈希
///   「票数 + 区间 + 数据代次」⇒ 两个**票不同、行数相同**的面板会撞键
///   ⇒ 复用到**别的面板**的因子列 ⇒ **静默错位**（不报错，数是错的）。
pub fn cache_key(panel: &Panel, ids: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(panel.fingerprint().as_bytes());
    for id in ids {
        hasher.update(b"|");
        hasher.update(id.as_bytes());
        // 定义进键：定义改了、id 没变也必须重算。
        if let Some(definition) = registry::definition_fingerprint(id) {
            hasher.update(b"|");
            hasher.update(definition.as_bytes());
        }
    }
    hex::encode(hasher.finalize())
}

/// Materialize the requested factors on the panel.
pub fn materialize(panel: &Panel, ids: &[String]) -> Result<Materialized, FactorError> {
    let key = cache_key(panel, ids);
    if let Some(hit) = cache().lock().ok().and_then(|c| c.get(&key)) {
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
        c.insert(key, Arc::new(out.clone()));
    }
    Ok(out)
}

/// 一个因子列的**缓存描述** —— 内容寻址键的输入（方案 §6.7）。
#[derive(Debug, Clone)]
pub struct ColumnSpec {
    /// 因子 id（= 列名）。
    pub factor_id: String,
    /// 因子版本（内置恒为 1；用户因子用定义版本）。
    pub version: u32,
    /// 定义指纹（公式 + 参数 + 注册表版本）。
    pub formula: String,
    /// **底层列**依赖（行情列，不是因子列）。
    pub deps: Vec<String>,
}

/// 内置因子的缓存描述。
pub fn builtin_column_spec(factor_id: &str) -> Option<ColumnSpec> {
    let definition = registry::definition_fingerprint(factor_id)?;
    Some(ColumnSpec {
        factor_id: factor_id.to_string(),
        version: 1,
        formula: definition,
        deps: registry::dependency_columns(factor_id)
            .into_iter()
            .collect(),
    })
}

/// 用户因子的缓存描述。
///
/// ★ **引用了别的因子**的用户因子**不缓存**（返回 `None`）：它的值取决于
///   那些因子列，而那些列不在「底层列」里 ⇒ 键钉不住它的输入 ⇒ 复用
///   别的面板的列会**静默**算错。宁可不算缓存，也不算错。
pub fn user_column_spec(
    factor_id: &str,
    version: u32,
    formula: &str,
    compiled: &crate::services::expr::CompiledExpr,
) -> Option<ColumnSpec> {
    if !compiled.factors.is_empty() {
        return None;
    }
    Some(ColumnSpec {
        factor_id: factor_id.to_string(),
        version,
        formula: format!("reg={}|user={formula}", registry::REGISTRY_REVISION),
        deps: compiled.columns.iter().cloned().collect(),
    })
}

/// 某因子在某面板上的**列缓存键**（内容寻址，方案 §6.7）。
pub fn column_cache_key(panel: &Panel, spec: &ColumnSpec) -> Option<String> {
    let mut deps = Vec::with_capacity(spec.deps.len());
    for name in &spec.deps {
        let hash = panel.column_hash(name)?;
        deps.push((name.clone(), hash));
    }
    Some(cache::fingerprint(
        &spec.factor_id,
        spec.version,
        &spec.formula,
        &deps,
        panel.height(),
        panel.revisions(),
        panel.row_identity(),
    ))
}

/// 这块面板**值不值得**缓存（§6.7：小于 5 万行不缓存）。
pub fn cacheable(panel: &Panel) -> bool {
    panel.height() >= cache::MIN_CACHE_ROWS
}

/// 取一列：命中 Redis 就用它，否则现算并回写（方案 §6.7）。
///
/// ★ **fail-open**：Redis 读不到 / 写不进 / 解不开 ⇒ 现算，**绝不**
///   因此返回 5xx（缓存是加速器，不是功能）。
/// ★ **行数必须对得上**：对不上就当没命中 —— 宁可重算，
///   也不把**别的面板**的列贴上来（那是静默错位）。
pub async fn cached_column(
    panel: &Panel,
    spec: Option<&ColumnSpec>,
    redis: Option<&ConnectionManager>,
    compute: impl FnOnce() -> Result<DataFrame, FactorError>,
) -> Result<DataFrame, FactorError> {
    let Some(redis) = redis else {
        return compute();
    };
    let Some(spec) = spec else {
        return compute();
    };
    if !cacheable(panel) {
        return compute();
    }
    let Some(key) = column_cache_key(panel, spec) else {
        return compute();
    };

    // 1. 读缓存。
    if let Some(bytes) = cache::get_column(Some(redis), &key).await {
        if let Some(values) = cache::decode_column(&bytes) {
            if values.len() == panel.height() {
                if let Some(column) = cache::column_from_values(&spec.factor_id, &values) {
                    let mut df = panel.df().clone();
                    if let Ok(out) = df.with_column(column) {
                        return Ok(out.clone());
                    }
                }
            }
        }
    }

    // 2. 现算。
    let out = compute()?;

    // 3. 回写（**算出来的每一列**都写 —— 依赖列下次也能命中）。
    //
    // ★ 跳过**面板的原始列**（`symbol` / `date` / `close` …）：那些不是
    //   算出来的因子列，写进去只是白占 Redis（而且「close」这种恰好与
    //   底层列同名的因子算出来也是原值，缓存它没有意义）。
    for name in out.get_columns().iter().map(|c| c.name().to_string()) {
        if name != spec.factor_id && super::panel::BASE_COLUMNS.contains(&name.as_str()) {
            continue;
        }
        let Some(column_spec) = builtin_column_spec(&name) else {
            continue;
        };
        let Some(column_key) = column_cache_key(panel, &column_spec) else {
            continue;
        };
        let Some(values) = cache::column_values(&out, &name) else {
            continue;
        };
        let bytes = cache::encode_column(&values);
        cache::put_column(Some(redis), &column_key, &bytes).await;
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
            // ★ 面板**已经带着**这一列 ⇒ 这个因子就是这一列（Base 因子的公式就是
            //   col(<同名列>)：close / open / high / low … 全部如此）。再物化一遍会在 agg 里产出**第二个同名列**
            //   ⇒ polars 直接报「duplicate: column with name 'close' has more than one occurrence」
            //   —— 「快捷体检」的默认因子里就有 close（每个分组的代表因子）⇒ 整批检验全挂。
            //   面板列已经就是它的值，不必再算一遍。
            if current.iter().any(|c| c == id) {
                if resolved.def.kind == FactorKind::Base {
                    continue;
                }
                // 非 Base 因子与面板列同名 ⇒ 面板列**不是**它的值（口径不同），
                // 静默沿用面板列会算出错的因子值 —— 明确报错，不近似。
                return Err(FactorError::UnsupportedFormula {
                    id: id.clone(),
                    reason: format!("因子 id 与面板列同名但口径不同: {id}"),
                });
            }
            agg_exprs.push(resolved.expr().alias(id.clone()));
            new_columns.push(id.clone());
        }
        if new_columns.is_empty() {
            // 这一趟全是「面板已带」的因子 —— 没有要算的列，不必再
            // group_by / agg / explode 一遍（也省一趟全表聚合）。
            continue;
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

    /// ★ 面板**已经带着**某些因子列 —— Base 因子的公式就是同名列的恒等式
    ///   （`close` 的公式是 `col("close")`）。物化它们时若再产出一列同名，polars 直接报
    ///   「duplicate: column with name 'close' has more than one occurrence」⇒ 「快捷体检」的默认因子
    ///   （每个分组的代表因子里就有 `close`）一跑就整批失败。
    #[test]
    fn a_base_factor_that_is_already_a_panel_column_is_not_materialized_twice() {
        let panel = panel();
        let out = materialize(&panel, &["close".to_string()]).unwrap();
        let close_columns = out
            .df
            .get_column_names()
            .iter()
            .filter(|name| name.as_str() == "close")
            .count();
        assert_eq!(
            close_columns, 1,
            "面板已带 close 这一列，不该再产出一列同名的"
        );
        // 值仍是面板的收盘价（AAA: 1..5, BBB: 10..50）。
        let close = column(&out.df, "close");
        assert!((close[0].unwrap() - 1.0).abs() < 1e-9);
        assert!((close[5].unwrap() - 10.0).abs() < 1e-9);
    }

    /// 面板同名列与要算的列混在一趟里时，两个都在（没有互相顶掉）。
    #[test]
    fn a_panel_column_and_a_computed_column_coexist() {
        let panel = panel();
        let out = materialize(&panel, &["close".to_string(), "ma3".to_string()]).unwrap();
        assert_eq!(
            out.df
                .get_column_names()
                .iter()
                .filter(|name| name.as_str() == "close")
                .count(),
            1
        );
        let ma = column(&out.df, "ma3");
        assert!((ma[0].unwrap() - 1.0).abs() < 1e-9);
        assert!((ma[5].unwrap() - 10.0).abs() < 1e-9);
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

    /// ★★ **弱键回归**：两个「**票不同、行数相同、区间相同、代次相同**」
    ///   的面板，缓存键**必须**不同。
    ///
    ///   旧键只哈希「票数 + 区间 + 数据代次」⇒ 这两个面板撞键 ⇒ 复用到
    ///   **别的面板**的因子列 ⇒ **静默错位**（结果是错的，而且不报错）。
    #[test]
    fn the_cache_key_follows_the_rows_not_just_the_row_count() {
        let first = panel();
        // 同样的行数、同样的日期、**不同的票**。
        let second = Panel::from_rows(&rows_for(&["XXX", "YYY"]), BTreeMap::new()).unwrap();

        // 行数一样、票数一样、代次一样 —— 只有「是哪几行」不同。
        assert_eq!(first.height(), second.height());
        assert_ne!(
            cache_key(&first, &["ma3".to_string()]),
            cache_key(&second, &["ma3".to_string()])
        );
    }

    /// ★ 面板装载时会**统一排序** ⇒ 输入顺序不同的两块面板行序一致
    ///   （因子列是按位置对齐回面板的，行序不一致就是错位）。
    #[test]
    fn the_panel_rows_are_sorted_consistently() {
        let mut rows = rows_for(&["AAA", "BBB"]);
        let ordered = Panel::from_rows(&rows, BTreeMap::new()).unwrap();
        rows.reverse();
        let reversed = Panel::from_rows(&rows, BTreeMap::new()).unwrap();
        assert_eq!(ordered.row_identity(), reversed.row_identity());
        assert_eq!(
            cache_key(&ordered, &["ma3".to_string()]),
            cache_key(&reversed, &["ma3".to_string()])
        );
    }

    /// ★★ **缓存列必须与面板逐行对齐** —— 缓存错了比不缓存更糟。
    #[test]
    fn a_cached_column_aligns_with_the_panel_rows() {
        let panel = panel();
        let out = materialize(&panel, &["ma3".to_string()]).unwrap();
        let values = super::super::cache::column_values(&out.df, "ma3").expect("values");
        assert_eq!(values.len(), panel.height());
        let bytes = super::super::cache::encode_column(&values);
        let back = super::super::cache::decode_column(&bytes).expect("decodes");
        assert_eq!(back, values);

        // 还原回面板 ⇒ 逐行一致（位置对齐，不是「大概一样」）。
        let column = super::super::cache::column_from_values("ma3", &back).expect("column");
        let restored = panel
            .df()
            .clone()
            .with_column(column)
            .expect("frame")
            .clone();
        for i in 0..panel.height() {
            assert_eq!(
                restored.column("ma3").unwrap().f64().unwrap().get(i),
                out.df.column("ma3").unwrap().f64().unwrap().get(i),
                "第 {i} 行错位"
            );
        }
    }

    /// ★ 缓存键必须跟着**依赖列的内容**与**行身份**走。
    #[test]
    fn the_column_cache_key_follows_the_dependency_content() {
        let panel = panel();
        let spec = builtin_column_spec("ma3").expect("spec");
        let key = column_cache_key(&panel, &spec).expect("key");
        assert_eq!(key, column_cache_key(&panel, &spec).expect("key"));

        // **别的面板**（行身份不同）⇒ 不同的键。
        let other = Panel::from_rows(&rows_for(&["XXX", "YYY"]), BTreeMap::new()).unwrap();
        let other_key = column_cache_key(&other, &spec).expect("key");
        assert_ne!(key, other_key, "不同面板的行身份不同 ⇒ 键必须不同");
    }

    /// 造一块面板（给定的票，各 5 天）。
    fn rows_for(codes: &[&str]) -> Vec<PanelRow> {
        let mut rows: Vec<PanelRow> = Vec::new();
        for (index, code) in codes.iter().enumerate() {
            let base = 1.0_f64 + index as f64 * 9.0;
            for i in 0..5_u32 {
                let close = base * (i as f64 + 1.0);
                rows.push(PanelRow {
                    code: (*code).to_string(),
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
        rows
    }
}
