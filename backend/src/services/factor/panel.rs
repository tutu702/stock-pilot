//! 因子面板 —— Polars **长表**（`date × symbol` 矩阵改成 `symbol/date/列` 行表）。
//!
//! 面板的列来自三张表（方案 §6.3 的「底层列的真实来源」）：
//!
//! | 列 | 来源 |
//! | :--- | :--- |
//! | `open/high/low/close/volume/amount` | `daily_bars`（**不复权**价） |
//! | `prev_close/change_pct/turnover_pct/limit_up/consecutive_limit_ups` | `daily_metrics` |
//! | `pe_ttm/pb/market_cap/float_cap` | `instrument_profile`（**静态**，pit=Announce） |
//! | `vwap` | 装载层现算 `amount / (volume × 100)`（`volume` 是手） |
//!
//! ★ 复权视图（`hfq` / `qfq`）**不在这里投影**：成交价与费用一律用原始价，
//!   信号用的连续价由 `services/backtest/price.rs` 在回测侧投影（§8.3）。
//!
//! ★ 长表而不是宽表：宽表（每列一只票 × 每行一天）在 Polars 里是
//!   `DataFrame` 的**列**，5000 票 × 250 日 = 125 万行 × 5000 列是不可
//!   能的；长表是一张 `125 万行 × N 列` 的表，`group_by(symbol)` 之后
//!   每个分组就是一只票的完整历史（§6.5）。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use polars::prelude::*;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::repositories;

/// 面板的列顺序 —— 物化时按这个顺序保留原始列。
pub const BASE_COLUMNS: &[&str] = &[
    "symbol",
    "date",
    "open",
    "high",
    "low",
    "close",
    "volume",
    "amount",
    "prev_close",
    "change_pct",
    "turnover_pct",
    "limit_up",
    "consecutive_limit_ups",
    "pe_ttm",
    "pb",
    "market_cap",
    "float_cap",
    "vwap",
];

/// 一张已装载的面板。
#[derive(Debug, Clone)]
pub struct Panel {
    df: DataFrame,
    symbols: Vec<String>,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    /// 数据代次 —— 内容寻址缓存键的输入之一（§6.7）。
    revisions: BTreeMap<String, i64>,
    /// 行身份摘要 —— 构造时算一次（缓存键的输入之一）。
    row_id: String,
    /// 列内容摘要的**记忆化**（同一块面板反复算依赖列的摘要很贵）。
    column_hashes: Arc<Mutex<BTreeMap<String, String>>>,
}

impl Panel {
    /// Load the panel from the database.
    ///
    /// `symbols` 为空表示**全市场**。区间为空表示**全部历史**。
    pub async fn load(
        db: &PgPool,
        symbols: Option<&[String]>,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) -> AppResult<Self> {
        let rows: Vec<PanelRow> = sqlx::query_as(
            "SELECT b.code                                            AS code,
                    b.trade_date                                      AS trade_date,
                    b.open::float8                                    AS open,
                    b.high::float8                                    AS high,
                    b.low::float8                                     AS low,
                    b.close::float8                                   AS close,
                    b.volume::float8                                  AS volume,
                    b.amount::float8                                  AS amount,
                    m.prev_close::float8                              AS prev_close,
                    m.change_pct::float8                              AS change_pct,
                    m.turnover_pct::float8                           AS turnover_pct,
                    m.limit_up                                        AS limit_up,
                    m.consecutive_limit_ups                           AS consecutive_limit_ups,
                    p.pe_ttm::float8                                  AS pe_ttm,
                    p.pb::float8                                      AS pb,
                    p.total_shares::float8                            AS total_shares,
                    p.float_shares::float8                            AS float_shares
             FROM daily_bars b
             LEFT JOIN daily_metrics m
                    ON m.code = b.code AND m.trade_date = b.trade_date
             LEFT JOIN instrument_profile p ON p.code = b.code
             WHERE ($1::text[] IS NULL OR b.code = ANY($1))
               AND ($2::date IS NULL OR b.trade_date >= $2)
               AND ($3::date IS NULL OR b.trade_date <= $3)
             ORDER BY b.code ASC, b.trade_date ASC",
        )
        .bind(symbols.map(|s| s.to_vec()))
        .bind(start)
        .bind(end)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("load factor panel: {e}")))?;

        let df = build_frame(&rows)?;
        let mut distinct: Vec<String> = Vec::new();
        for r in &rows {
            if !distinct.contains(&r.code) {
                distinct.push(r.code.clone());
            }
        }
        let revisions = repositories::dataset_revision::snapshot(db)
            .await
            .unwrap_or_default();

        let row_id = super::cache::row_identity(&df);
        Ok(Self {
            df,
            symbols: distinct,
            start,
            end,
            revisions,
            row_id,
            column_hashes: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Build a panel from rows that are already in memory (tests, warm-up jobs).
    pub fn from_rows(rows: &[PanelRow], revisions: BTreeMap<String, i64>) -> AppResult<Self> {
        let df = build_frame(rows)?;
        let mut distinct: Vec<String> = Vec::new();
        for r in rows {
            if !distinct.contains(&r.code) {
                distinct.push(r.code.clone());
            }
        }
        let row_id = super::cache::row_identity(&df);
        Ok(Self {
            df,
            symbols: distinct,
            start: None,
            end: None,
            revisions,
            row_id,
            column_hashes: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// The long table.
    pub fn df(&self) -> &DataFrame {
        &self.df
    }

    /// The number of rows.
    pub fn height(&self) -> usize {
        self.df.height()
    }

    /// The instruments in the panel.
    pub fn symbols(&self) -> &[String] {
        &self.symbols
    }

    /// The data revisions this panel was built from.
    pub fn revisions(&self) -> &BTreeMap<String, i64> {
        &self.revisions
    }

    /// **行身份** —— `(symbol, date)` 序列的摘要（方案 §6.7）。
    ///
    /// ★ 为什么行数不够：两组不同的票可能有**同样的行数**、同样的数据
    ///   代次 ⇒ 只按行数 + 代次做键，两个面板会撞键 ⇒ 复用到别的面板的
    ///   因子列 ⇒ **静默错位**（不是报错，是算出来的数不对）。
    pub fn row_identity(&self) -> &str {
        &self.row_id
    }

    /// 一列的**内容摘要** —— 缓存键的依赖段（方案 §6.7）。
    pub fn column_hash(&self, name: &str) -> Option<String> {
        if let Ok(map) = self.column_hashes.lock() {
            if let Some(hit) = map.get(name) {
                return Some(hit.clone());
            }
        }
        let hash = super::cache::column_hash(&self.df, name)?;
        if let Ok(mut map) = self.column_hashes.lock() {
            map.insert(name.to_string(), hash.clone());
        }
        Some(hash)
    }

    /// The content fingerprint — the input of the cache key (§6.7).
    ///
    /// ★ 必须对「**依赖列的值变了**」「**无关列变了**」「**行序变了**」
    ///   三种变化敏感：前两者靠数据代次（`dataset_revision`），行序靠
    ///   标的集合与区间本身。指纹相同 → 缓存可复用。
    pub fn fingerprint(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(self.symbols.len() + 4);
        parts.push(format!("symbols={}", self.symbols.len()));
        parts.push(format!("start={:?}", self.start));
        parts.push(format!("end={:?}", self.end));
        for (table, rev) in &self.revisions {
            parts.push(format!("{table}={rev}"));
        }
        // ★ 行身份进指纹 —— 光有「票数 + 区间 + 代次」钉不住**是哪几行**
        //   （同样 100 只票的两个面板 ⇒ 旧指纹撞车 ⇒ 拿到别人的列）。
        parts.push(format!("rows={}", self.row_identity()));
        parts.join("|")
    }
}

/// 一行面板数据（SQL 行的映射）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PanelRow {
    pub code: String,
    pub trade_date: NaiveDate,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: Option<f64>,
    pub volume: Option<f64>,
    pub amount: Option<f64>,
    pub prev_close: Option<f64>,
    pub change_pct: Option<f64>,
    pub turnover_pct: Option<f64>,
    pub limit_up: Option<bool>,
    pub consecutive_limit_ups: Option<i32>,
    pub pe_ttm: Option<f64>,
    pub pb: Option<f64>,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
}

/// 把行装成长表。
fn build_frame(rows: &[PanelRow]) -> AppResult<DataFrame> {
    let mut symbols: Vec<String> = Vec::with_capacity(rows.len());
    let mut dates: Vec<NaiveDate> = Vec::with_capacity(rows.len());
    let mut open: Vec<f64> = Vec::with_capacity(rows.len());
    let mut high: Vec<f64> = Vec::with_capacity(rows.len());
    let mut low: Vec<f64> = Vec::with_capacity(rows.len());
    let mut close: Vec<f64> = Vec::with_capacity(rows.len());
    let mut volume: Vec<f64> = Vec::with_capacity(rows.len());
    let mut amount: Vec<f64> = Vec::with_capacity(rows.len());
    let mut prev_close: Vec<f64> = Vec::with_capacity(rows.len());
    let mut change_pct: Vec<f64> = Vec::with_capacity(rows.len());
    let mut turnover_pct: Vec<f64> = Vec::with_capacity(rows.len());
    let mut limit_up: Vec<f64> = Vec::with_capacity(rows.len());
    let mut consecutive: Vec<f64> = Vec::with_capacity(rows.len());
    let mut pe_ttm: Vec<f64> = Vec::with_capacity(rows.len());
    let mut pb: Vec<f64> = Vec::with_capacity(rows.len());
    let mut market_cap: Vec<f64> = Vec::with_capacity(rows.len());
    let mut float_cap: Vec<f64> = Vec::with_capacity(rows.len());
    let mut vwap: Vec<f64> = Vec::with_capacity(rows.len());

    for r in rows {
        symbols.push(r.code.clone());
        dates.push(r.trade_date);
        let o = r.open.unwrap_or(0.0);
        let h = r.high.unwrap_or(0.0);
        let l = r.low.unwrap_or(0.0);
        let c = r.close.unwrap_or(0.0);
        let v = r.volume.unwrap_or(0.0);
        let a = r.amount.unwrap_or(0.0);
        open.push(o);
        high.push(h);
        low.push(l);
        close.push(c);
        volume.push(v);
        amount.push(a);
        prev_close.push(r.prev_close.unwrap_or(0.0));
        change_pct.push(r.change_pct.unwrap_or(0.0));
        turnover_pct.push(r.turnover_pct.unwrap_or(0.0));
        limit_up.push(if r.limit_up.unwrap_or(false) {
            1.0
        } else {
            0.0
        });
        consecutive.push(r.consecutive_limit_ups.unwrap_or(0) as f64);
        pe_ttm.push(r.pe_ttm.unwrap_or(0.0));
        pb.push(r.pb.unwrap_or(0.0));
        // 市值 = 价 × 股本（股本单位是股，与既有 `services/stocks.rs` 同口径）。
        market_cap.push(c * r.total_shares.unwrap_or(0.0));
        float_cap.push(c * r.float_shares.unwrap_or(0.0));
        // 成交均价 = 成交额 / (手数 × 100)。
        vwap.push(if v > 0.0 { a / (v * 100.0) } else { 0.0 });
    }

    let df = DataFrame::new(vec![
        Column::from(Series::new("symbol".into(), symbols)),
        Column::from(Series::new("date".into(), dates)),
        Column::from(Series::new("open".into(), open)),
        Column::from(Series::new("high".into(), high)),
        Column::from(Series::new("low".into(), low)),
        Column::from(Series::new("close".into(), close)),
        Column::from(Series::new("volume".into(), volume)),
        Column::from(Series::new("amount".into(), amount)),
        Column::from(Series::new("prev_close".into(), prev_close)),
        Column::from(Series::new("change_pct".into(), change_pct)),
        Column::from(Series::new("turnover_pct".into(), turnover_pct)),
        Column::from(Series::new("limit_up".into(), limit_up)),
        Column::from(Series::new("consecutive_limit_ups".into(), consecutive)),
        Column::from(Series::new("pe_ttm".into(), pe_ttm)),
        Column::from(Series::new("pb".into(), pb)),
        Column::from(Series::new("market_cap".into(), market_cap)),
        Column::from(Series::new("float_cap".into(), float_cap)),
        Column::from(Series::new("vwap".into(), vwap)),
    ])
    .map_err(|e| AppError::Internal(format!("build factor panel: {e}")))?;

    // ★ **面板的行序必须与物化结果的行序逐行一致** —— 因子列是按位置
    //   对齐回面板的（§7.9.5「掩码按位置回填」同一纪律）。SQL 的
    //   `ORDER BY code` 用的是数据库排序规则，与 Rust 的字节序**不一定
    //   一样**（大小写 / 标点 / 本地化规则）⇒ 这里统一按 `(symbol, date)`
    //   排一次，和 `materialize` 的收尾排序用**同一个** polars 排序。
    //   不排 ⇒ 缓存命中时列与行**错位**，而且**不报错**。
    let df = df
        .lazy()
        .sort(["symbol", "date"], SortMultipleOptions::default())
        .collect()
        .map_err(|e| AppError::Internal(format!("sort factor panel: {e}")))?;

    Ok(df)
}
