//! The run spec —— 方案 §8.2「三段式契约」与 §8.7「证据链」.
//!
//! ★ **回测结果必须能回答两个问题**：「跑的是**哪份数据**」与
//!   「跑的是**哪份代码**」。
//!
//!   | 问题 | 答案在哪 |
//!   | :--- | :--- |
//!   | 哪份数据 | DataLock —— 数据代次 + 行数 + 区间 + 复权锚点 |
//!   | 哪份代码 | StrategySnapshot —— .py 的 sha256 + 参数指纹 + 求值后端 |
//!
//!   两者的规范化哈希就是 lock_hash：**同 lock_hash ⇒ 同一次运行**；
//!   反过来，代码改了 / 数据换了 / 锚点变了 ⇒ hash 变 ⇒ 旧结果不可
//!   直接复用。
//!
//! ★ **规范化 JSON 必须递归排序键**（§18.14 的同款纪律：靠默认值 /
//!   靠键序的地方必须写死）。否则「同一个东西」会算出两个 hash ——
//!   那比没有 hash 更糟：它会让人以为「两次结果不同 = 两次输入不同」。
//!
//! ★ **落盘**：RunSpec 序列化后写 backtest_reports.spec_json，
//!   lock_hash 写 backtest_tasks.lock_hash —— 「这个结果是怎么来的」
//!   必须能用一条 SQL 查回（§8.2）。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::repositories::{adj_factor, dataset_revision};
use crate::services::backtest::engine::EngineSpec;
use crate::services::strategy::types::{ExecutionBackend, Params};

/// The spec version —— 契约本身变了就换它。
pub const SPEC_VERSION: &str = "sp-backtest-spec/1";

/// The A-share rule preset —— 涨跌停分档 / 费用表变了就换它。
pub const RULES_VERSION: &str = "cn-rules/2026.2";

/// The engine id —— 撮合内核换了就换它（§8.2）。
pub const ENGINE_ID: &str = "akquant";

/// The engine version —— 上游升级即口径变更（§8.8）。
pub const ENGINE_VERSION: &str = "akquant/0.4.13";

/// The price basis —— §8.2 的 PriceBasis.
///
/// ★ **信号用复权连续价、成交用原始价**（§8.3.2）：送进撮合的永远是
///   原始价，复权价只给因子与信号用。这个字段记的是**信号那一侧**
///   的口径，进 lock_hash —— 换锚点就是换价，换价就是换结果。
///
/// ★ **口径只有一份**：models::market::PriceBasis 是**数据契约**
///   （models 层），这里直接转出 —— 两个同名枚举各改各的，早晚对不上。
pub use crate::models::market::PriceBasis;

/// The anchor that actually takes effect —— **纯函数**。
///
/// ★ 不复权没有锚点（§18.16.9：只写真正生效的东西）—— 所以这里返回
///   None，而不是一个「有字段但没生效」的日期。
pub fn effective_anchor(basis: PriceBasis, anchor: NaiveDate) -> Option<NaiveDate> {
    match basis {
        PriceBasis::Raw => None,
        _ => Some(anchor),
    }
}

/// The fingerprint of the strategy —— 「跑的是哪份代码」（§8.2）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrategySnapshot {
    /// The strategy id —— .py 的 META.id 或 DB 策略的 uuid。
    pub id: String,
    /// The sha256 of the .py source。
    ///
    /// ★ .py 是**可执行代码**，所以「跑的是哪份代码」和「跑的是哪份
    ///   数据」一样必须可追溯（§8.2 的「策略代码进证据链」）。
    pub code_sha256: String,
    /// The evaluation backend —— 策略求值走哪条路。
    pub execution_backend: String,
    /// The fingerprint of the effective parameters.
    pub params_sha256: String,
    /// The carrier path —— **相对 STRATEGY_DIR**（§9.1）。
    #[serde(default)]
    pub code_path: Option<String>,
    /// The fingerprint of the **signals** the strategy references (§7.1).
    ///
    /// ★ 信号是策略的一部分：信号表达式改了，回测结果就可能变，而
    ///   `.py` 的 sha256 **不会**变 —— 少了这一项，证据链就答不出
    ///   「同一个 hash 为什么出了两个结果」（§8.2 的同款纪律）。
    #[serde(default)]
    pub signals_sha256: String,
}

impl StrategySnapshot {
    /// Build the snapshot of a resolved strategy.
    pub fn of(
        id: &str,
        code_sha256: &str,
        backend: ExecutionBackend,
        params: &Params,
        code_path: Option<String>,
        signals_sha256: &str,
    ) -> Self {
        Self {
            id: id.to_string(),
            code_sha256: code_sha256.to_string(),
            execution_backend: backend.as_str().to_string(),
            params_sha256: sha256_of(&canonical_json(params)),
            code_path,
            signals_sha256: signals_sha256.to_string(),
        }
    }
}

/// The fingerprint of the data —— 「跑的是哪份数据」（§8.2）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DataLock {
    /// The dataset revisions —— daily_bars / daily_metrics / adj_factor。
    ///
    /// ★ 数据代次变化 ⇒ 进行中任务的结果作废（§8.6）：代次是**写侧
    ///   显式 bump** 的（这两张表没有可用的时间戳列，触发器做不到）。
    pub revision: BTreeMap<String, i64>,
    /// How many daily_bars rows the window holds.
    pub bars_rows: i64,
    /// How many daily_metrics rows the window holds.
    pub metrics_rows: i64,
    /// How many adj_factor rows cover the window.
    pub adj_rows: i64,
    /// The corporate-action events the provider **dropped**。
    ///
    /// ★ 丢事件 ≠ 缺行：累积链少乘一段，qfq 价错但库里看起来有数据
    ///   （§12.2 场景 17）。非 0 时该标的的复权价不可信。
    pub adj_events_dropped: i64,
    /// The price anchor —— 前复权的锚点，默认 = 区间末日。
    ///
    /// ★ **不复权时是 null**（§18.16.9：「只写真正生效的东西」）：
    ///   不复权没有锚点，写一个「有字段但没生效」的锚点会让证据链看起来
    ///   比实际严谨。
    pub price_anchor_date: Option<NaiveDate>,
    /// The price basis of the signal side.
    pub price_basis: PriceBasis,
    /// The universe — sorted and deduped.
    pub universe: Vec<String>,
    /// The window start.
    pub start: NaiveDate,
    /// The window end.
    pub end: NaiveDate,
}

impl DataLock {
    /// Load the fingerprint of the window.
    pub async fn load(
        db: &PgPool,
        universe: &[String],
        start: NaiveDate,
        end: NaiveDate,
        price_basis: PriceBasis,
        price_anchor_date: NaiveDate,
    ) -> AppResult<Self> {
        let revision = dataset_revision::snapshot(db).await?;
        let bars_rows = count_window(db, "daily_bars", universe, start, end).await?;
        let metrics_rows = count_window(db, "daily_metrics", universe, start, end).await?;
        let adj_rows = count_window(db, "adj_factor", universe, start, end).await?;
        let adj_events_dropped = adj_factor::dropped_total_in(db, universe).await?;
        Ok(Self {
            revision,
            bars_rows,
            metrics_rows,
            adj_rows,
            adj_events_dropped,
            // ★ 不复权没有锚点 —— 写一个「没生效」的字段就是假象。
            price_anchor_date: effective_anchor(price_basis, price_anchor_date),
            price_basis,
            universe: universe.to_vec(),
            start,
            end,
        })
    }
}

/// The locked input of one run —— 方案 §8.2 的 RunSpec。
///
/// ★ **只写「真正生效」的东西**（§18.16.9）：没落地的字段不进 spec，
///   否则证据链会出现「有字段但没生效」的假象 —— 那比缺字段更坏。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunSpec {
    /// The spec version.
    pub spec_version: String,
    /// The semantics version —— 换撮合实现或换任一侧 Polars 必须换它。
    pub semantics_version: String,
    /// The strategy fingerprint.
    pub strategy: StrategySnapshot,
    /// The data fingerprint.
    pub data: DataLock,
    /// The rule preset version.
    pub rules_version: String,
    /// The engine id.
    pub engine_id: String,
    /// The engine version.
    pub engine_version: String,
    /// The engine configuration —— **每一个开关都写死**（§8.3.2）。
    pub config: EngineSpec,
}

impl RunSpec {
    /// Build the spec of one run.
    pub fn new(
        semantics_version: &str,
        strategy: StrategySnapshot,
        data: DataLock,
        config: EngineSpec,
    ) -> Self {
        Self {
            spec_version: SPEC_VERSION.to_string(),
            semantics_version: semantics_version.to_string(),
            strategy,
            data,
            rules_version: RULES_VERSION.to_string(),
            engine_id: ENGINE_ID.to_string(),
            engine_version: ENGINE_VERSION.to_string(),
            config,
        }
    }

    /// The fingerprint of the whole run —— §8.2。
    ///
    /// ★ 「同 lock_hash 必须同结果」是**复现性**的唯一凭据：它覆盖
    ///   策略代码、参数、数据代次、区间、复权锚点与引擎配置。少覆盖
    ///   一项，就有一类「结果变了但说不清为什么」的场景。
    pub fn lock_hash(&self) -> String {
        sha256_of(&canonical_json(self))
    }

    /// The canonical JSON of the spec —— 落库的那一份。
    pub fn canonical(&self) -> Value {
        canonical_json(self)
    }
}

/// The canonical JSON of a value —— **every object's keys are sorted, recursively**。
///
/// ★ 键序不是语义：不排序的话，同一个 spec 会因为字段声明顺序不同
///   算出两个 hash（§18.14 的同款纪律）。
pub fn canonical_json<T: Serialize>(value: &T) -> Value {
    let raw = serde_json::to_value(value).unwrap_or(Value::Null);
    sort_keys(raw)
}

/// The sha256 of a JSON value —— hex, 64 chars.
pub fn sha256_of(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hex::encode(hasher.finalize())
}

/// Recursively sort the keys of every object.
fn sort_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            let mut sorted: Map<String, Value> = Map::new();
            for key in keys {
                let child = map.get(&key).cloned().unwrap_or(Value::Null);
                sorted.insert(key, sort_keys(child));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_keys).collect()),
        other => other,
    }
}

/// Count the rows of one table inside the window.
///
/// ★ 表名是**编译期白名单**里的常量，绝不来自请求。
async fn count_window(
    db: &PgPool,
    table: &str,
    universe: &[String],
    start: NaiveDate,
    end: NaiveDate,
) -> AppResult<i64> {
    const TABLES: [&str; 3] = ["daily_bars", "daily_metrics", "adj_factor"];
    if !TABLES.contains(&table) {
        return Err(AppError::Internal(format!("unknown table: {table}")));
    }
    let count: Option<i64> = if universe.is_empty() {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE trade_date BETWEEN $1 AND $2");
        sqlx::query_scalar(&sql)
            .bind(start)
            .bind(end)
            .fetch_one(db)
            .await
    } else {
        let sql = format!(
            "SELECT COUNT(*) FROM {table} WHERE trade_date BETWEEN $1 AND $2 AND code = ANY($3)"
        );
        sqlx::query_scalar(&sql)
            .bind(start)
            .bind(end)
            .bind(universe)
            .fetch_one(db)
            .await
    }
    .map_err(|e| AppError::Internal(format!("count {table}: {e}")))?;
    Ok(count.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_spec() -> EngineSpec {
        EngineSpec::default()
    }

    fn data_lock() -> DataLock {
        DataLock {
            revision: BTreeMap::from([
                ("adj_factor".to_string(), 3),
                ("daily_bars".to_string(), 12),
                ("daily_metrics".to_string(), 12),
            ]),
            bars_rows: 182_340,
            metrics_rows: 3_650,
            adj_rows: 412,
            adj_events_dropped: 0,
            price_anchor_date: Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()),
            price_basis: PriceBasis::Qfq,
            universe: vec!["600519".to_string()],
            start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            end: NaiveDate::from_ymd_opt(2026, 12, 4).unwrap(),
        }
    }

    fn snapshot() -> StrategySnapshot {
        StrategySnapshot::of(
            "breakout_ma20",
            "abc123",
            ExecutionBackend::PolarsExpr,
            &BTreeMap::from([("window".to_string(), Value::from(20))]),
            Some("builtin/breakout_ma20.py".to_string()),
            "sig-sha",
        )
    }

    fn spec() -> RunSpec {
        RunSpec::new("sp.cn.daily.v1", snapshot(), data_lock(), engine_spec())
    }

    #[test]
    fn the_same_spec_has_the_same_hash() {
        assert_eq!(spec().lock_hash(), spec().lock_hash());
        assert_eq!(spec().lock_hash().len(), 64);
    }

    #[test]
    fn a_different_anchor_changes_the_hash() {
        let mut other = spec();
        other.data.price_anchor_date = Some(NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn a_different_price_basis_changes_the_hash() {
        let mut other = spec();
        other.data.price_basis = PriceBasis::Raw;
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn the_raw_basis_has_no_anchor() {
        // ★ §18.16.9：「只写真正生效的东西」—— 不复权没有锚点，
        //   写一个「有字段但没生效」的锚点会让证据链看起来比实际严谨。
        let anchor = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        assert_eq!(effective_anchor(PriceBasis::Raw, anchor), None);
        assert_eq!(effective_anchor(PriceBasis::Qfq, anchor), Some(anchor));
        assert_eq!(effective_anchor(PriceBasis::Hfq, anchor), Some(anchor));
    }

    #[test]
    fn a_different_code_fingerprint_changes_the_hash() {
        let mut other = spec();
        other.strategy.code_sha256 = "def456".to_string();
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn different_parameters_change_the_hash() {
        let mut other = spec();
        other.strategy.params_sha256 = sha256_of(&canonical_json(&BTreeMap::from([(
            "window".to_string(),
            Value::from(30),
        )])));
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn a_different_dataset_revision_changes_the_hash() {
        let mut other = spec();
        other.data.revision.insert("daily_bars".to_string(), 13);
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn a_different_config_changes_the_hash() {
        let mut other = spec();
        other.config.top_n = 5;
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn a_different_window_changes_the_hash() {
        let mut other = spec();
        other.data.end = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        assert_ne!(spec().lock_hash(), other.lock_hash());
    }

    #[test]
    fn the_canonical_json_sorts_the_keys_recursively() {
        let raw = serde_json::json!({
            "b": 1,
            "a": {"z": 2, "y": {"n": 3, "m": 4}},
        });
        let canonical = canonical_json(&raw);
        let text = canonical.to_string();
        assert_eq!(text, r#"{"a":{"y":{"m":4,"n":3},"z":2},"b":1}"#);
    }

    #[test]
    fn the_hash_does_not_depend_on_the_key_order() {
        let one = serde_json::json!({"a": 1, "b": 2});
        let other = serde_json::json!({"b": 2, "a": 1});
        assert_eq!(
            sha256_of(&canonical_json(&one)),
            sha256_of(&canonical_json(&other))
        );
    }

    #[test]
    fn the_spec_carries_the_contract_versions() {
        let spec = spec();
        assert_eq!(spec.spec_version, SPEC_VERSION);
        assert_eq!(spec.rules_version, RULES_VERSION);
        assert_eq!(spec.engine_id, ENGINE_ID);
        assert_eq!(spec.engine_version, ENGINE_VERSION);
    }
}
