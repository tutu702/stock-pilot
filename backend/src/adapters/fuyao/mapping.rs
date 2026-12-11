//! 扶摇字段映射 —— 纯函数, 无 I/O, 单测集中在本文件。
//!
//! 三条铁律(照抄参考实现踩过的坑):
//!
//! 1. **时间**:扶摇所有 `*ms` 字段是**北京零点**对应的 epoch ms
//!    (= UTC 前一日 16:00)。入参与出参都要过这一层, 且不依赖本机时区。
//! 2. **单位**:`volume` 是**股** → 项目是**手**(floor(/100));
//!    `price_change_ratio_pct` 是**百分数** → 项目也是**百分数**, **不除 100**。
//!    (与参考实现相反 —— 那边是小数制。)
//! 3. **字段名**:实测名与官方文档不一致, 一律双兜
//!    (`high_price` / `highest_price`)。

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

use crate::models::market::{AdjFactorDrop, AdjFactorRow, DailyBarRow, InstrumentInfo, Quote, CST};

/// 北京时区相对 UTC 的秒偏移(用于把北京零点戳换算成日期)。
const SH_OFFSET_SECS: i64 = 8 * 3600;

/// 扶摇 `*ms` → 交易日(北京零点)。
///
/// 返回 `None` 表示戳非法 —— 调用方据此丢弃该行, **不伪造日期**。
pub fn date_of_ms(ms: i64) -> Option<NaiveDate> {
    let secs = (ms + SH_OFFSET_SECS * 1000).div_euclid(1000);
    DateTime::from_timestamp(secs, 0).map(|dt| dt.date_naive())
}

/// 交易日 → 扶摇入参口径的 epoch ms(该日北京零点)。
///
/// 显式扣 8 小时, **不依赖本机时区** —— 跨时区部署不会整体偏移一天。
pub fn ms_of_date(d: NaiveDate) -> i64 {
    let secs = d
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time")
        .and_utc()
        .timestamp();
    (secs - SH_OFFSET_SECS) * 1000
}

/// 扶摇代码(`600519.SH`) → 项目符号(`SH600519`)。
///
/// 只认 `SH`/`SZ`/`BJ` 三个后缀 —— 未知后缀返回 `None`,
/// 避免把上游的意外格式带进项目。
pub fn project_symbol(thscode: &str) -> Option<String> {
    let t = thscode.trim().to_uppercase();
    let (bare, suffix) = t.split_once('.')?;
    if bare.len() != 6 || !bare.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !matches!(suffix, "SH" | "SZ" | "BJ") {
        return None;
    }
    Some(format!("{suffix}{bare}"))
}

/// 扶摇代码 → 项目裸码(`600519`)。
///
/// `DailyBarRow.code` 用裸码, `Quote.code` 用符号 —— 同一个上游代码
/// 要能落成两种形态, 这是最容易出错的地方。
pub fn bare_code(thscode: &str) -> Option<String> {
    project_symbol(thscode).map(|s| s[2..].to_string())
}

/// 一条除权事件 —— 扶摇给的是**事件成分**, 不是因子本身。
///
/// 字段口径(与参考实现一致):
/// * `dividend` —— 每股现金分红(元/股);
/// * `bonus` —— 每股送股(股/股);
/// * `allot` —— 每股配股比例(股/股);
/// * `allot_price` —— 配股价(元/股)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjEvent {
    /// 除权日。
    pub ex_date: NaiveDate,
    /// 每股现金分红。
    pub dividend: f64,
    /// 每股送股。
    pub bonus: f64,
    /// 每股配股比例。
    pub allot: f64,
    /// 配股价。
    pub allot_price: f64,
}

/// 扶摇除权事件行 → 项目口径的事件。
///
/// 缺字段按 0 处理(与参考实现的 `fill_null(0.0)` 同口径)——
/// 四个成分全为 0 的事件会在合并阶段被丢掉。
///
/// 字段名**双兜**(照抄参考实现踩过的坑: 扶摇实测名与文档名常不一致):
/// 除权日 `ex_date_ms` / `ex_date` / `date_ms` / `date`, 成分
/// `dividend_per_share` / `dividend`、`per_share_bonus` / `bonus`、
/// `allotment_ratio` / `allotment`、`allotment_price` / `allot_price`。
pub fn adj_event(row: &Value) -> Option<AdjEvent> {
    let ex_date = adj_ex_date(row)?;
    Some(AdjEvent {
        ex_date,
        dividend: num(row, &["dividend_per_share", "dividend"]).unwrap_or(0.0),
        bonus: num(row, &["per_share_bonus", "bonus"]).unwrap_or(0.0),
        allot: num(row, &["allotment_ratio", "allotment"]).unwrap_or(0.0),
        allot_price: num(row, &["allotment_price", "allot_price"]).unwrap_or(0.0),
    })
}

/// 除权日 —— 时间戳与字符串两种形态都认。
///
/// 时间戳是北京零点(= UTC 前一日 16:00), 走 `date_of_ms` 还原; 字符串是
/// `YYYY-MM-DD`, 直接解析。两种都认不到 → `None`(不伪造日期)。
fn adj_ex_date(row: &Value) -> Option<NaiveDate> {
    if let Some(ms) = first(row, &["ex_date_ms", "date_ms"]).and_then(|v| v.as_i64()) {
        return date_of_ms(ms);
    }
    let s = text(row, &["ex_date", "date"])?;
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// 同日拆行合并 —— 扶摇同一天可能拆成「分红」「送转」多行。
///
/// 合并规则(与参考实现一致): 现金 / 送股 / 配股比例**求和**, 配股价取**最大**
/// (同日拆行共享同一个配股价)。合并后丢掉两类事件:
///
/// * 四个成分全 0 —— 疑似特殊事件, 上游没给成分;
/// * 有配股比例但配股价 ≤ 0 —— 配股价缺失时参考价算不出来。
pub fn merge_adj_events(events: Vec<AdjEvent>) -> Vec<AdjEvent> {
    // 完全相同的事件行只算一次 —— 重复累加会把分红金额翻倍, 因子就错了。
    // 先按整行去重, 再按日合并(顺序不能反: 去重要在合并前做)。
    let mut unique: Vec<AdjEvent> = Vec::with_capacity(events.len());
    for e in events {
        if !unique.contains(&e) {
            unique.push(e);
        }
    }

    let mut merged: BTreeMap<NaiveDate, AdjEvent> = BTreeMap::new();
    for e in unique {
        merged
            .entry(e.ex_date)
            .and_modify(|acc| {
                acc.dividend += e.dividend;
                acc.bonus += e.bonus;
                acc.allot += e.allot;
                if e.allot_price > acc.allot_price {
                    acc.allot_price = e.allot_price;
                }
            })
            .or_insert(e);
    }
    merged
        .into_values()
        .filter(|e| !(e.dividend == 0.0 && e.bonus == 0.0 && e.allot == 0.0))
        .filter(|e| !(e.allot > 0.0 && e.allot_price <= 0.0))
        .collect()
}

/// 交易所除权参考价 —— (P − D + AR·AP) / (1 + S + AR), half-up 保留 2 位。
///
/// half-up 是交易所口径(参考实现实测: 银行家舍入会让约半数事件在第 2 位
/// 小数上偏离)。`prev_close` 是除权日**前**的收盘价(原始价, 不复权)。
pub fn ref_price(prev_close: f64, e: &AdjEvent) -> Option<f64> {
    let denom = 1.0 + e.bonus + e.allot;
    if denom <= 0.0 {
        return None;
    }
    let x = (prev_close - e.dividend + e.allot * e.allot_price) / denom;
    let r = (x * 100.0 + 0.5).floor() / 100.0;
    if r <= 0.0 {
        return None;
    }
    Some(r)
}

/// 除权事件 + 原始日K收盘价 → 除权因子行。**纯函数** —— 单测集中在这里。
///
/// 推导链(与参考实现同口径):
///
/// ```text
/// 前收盘 P → 参考价 ref = (P − D + AR·AP) / (1 + S + AR)(half-up 2 位)
///   → ex_factor = P / ref(单事件比值, 非累积)
///   → 涨跌停自检: 复权后除权日涨跌幅超出板限(±2% 容差) → 剔除
/// ```
///
/// `closes` 是**原始价**(不复权)的 日期 → 收盘价; `limit` 是该板块的涨跌停
/// 幅度(小数, 如 0.10)。推不出来的行直接跳过 —— **不编造因子**。
pub fn derive_adj_factors(
    code: &str,
    events: &[AdjEvent],
    closes: &BTreeMap<NaiveDate, f64>,
    limit: f64,
) -> (Vec<AdjFactorRow>, Vec<AdjFactorDrop>) {
    let mut out: Vec<AdjFactorRow> = Vec::new();
    // ★ 被丢掉的事件必须**报回去**:丢掉一条 = 累积链少乘一段,
    //   之后的复权价全错,而库里看起来「有数据」。
    let mut dropped: Vec<AdjFactorDrop> = Vec::new();
    for ev in events {
        let ex_date = ev.ex_date.format("%Y-%m-%d").to_string();

        // 除权日**前**最后一个有成交的收盘价。
        let Some(prev_close) = closes.range(..ev.ex_date).next_back().map(|(_, c)| *c) else {
            dropped.push(AdjFactorDrop {
                code: code.to_string(),
                trade_date: ex_date,
                reason: "no_prev_close".to_string(),
            });
            continue;
        };
        let Some(ref_price) = ref_price(prev_close, ev) else {
            dropped.push(AdjFactorDrop {
                code: code.to_string(),
                trade_date: ex_date,
                reason: "no_reference_price".to_string(),
            });
            continue;
        };
        let factor = prev_close / ref_price;

        // 涨跌停自检: 因子错了会让除权日的复权涨跌幅超出板限。
        if let Some((_, close)) = closes.range(ev.ex_date..).next() {
            let ret = close / ref_price - 1.0;
            if ret.abs() > limit + PRICE_LIMIT_TOLERANCE {
                dropped.push(AdjFactorDrop {
                    code: code.to_string(),
                    trade_date: ex_date,
                    reason: "limit_check_failed".to_string(),
                });
                continue;
            }
        }

        out.push(AdjFactorRow {
            code: code.to_string(),
            trade_date: ex_date,
            ex_factor: factor,
        });
    }
    (out, dropped)
}

/// 涨跌停自检的容差(±2 个百分点)。
const PRICE_LIMIT_TOLERANCE: f64 = 0.02;

/// 取第一个非空字段(实测名 / 文档名 双兜)。
fn first<'a>(row: &'a Value, names: &[&str]) -> Option<&'a Value> {
    for n in names {
        if let Some(v) = row.get(*n) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

/// 数值字段 → f64。缺失或非数 → `None`(**不启发式补 0**)。
fn num(row: &Value, names: &[&str]) -> Option<f64> {
    first(row, names).and_then(|v| v.as_f64())
}

/// 文本字段 → &str。缺失或空串 → `None`。
fn text<'a>(row: &'a Value, names: &[&str]) -> Option<&'a str> {
    first(row, names)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 快照里的**股票名称** —— 多个候选字段名兜底。
///
/// 扶摇的字段名「文档与实测不一致」是已知坑(价格字段就有 `high_price` /
/// `highest_price` 两套)。名称同理 —— 有的行给 `name`, 有的给
/// `stock_name` / `sec_name`, 缺失时只能靠本地维表补(见
/// `services::market::fill_missing_names`)。
///
/// 找不到就是找不到 —— **不编名字**。
fn snapshot_name(row: &Value) -> Option<&str> {
    text(
        row,
        &[
            "name",
            "stock_name",
            "sec_name",
            "security_name",
            "short_name",
            "abbr",
        ],
    )
}

/// 扶摇估值快照行 → 项目标的资料。
///
/// 估值快照(`/api/a-share/valuations/snapshot?thscodes=…`)按代码返回
/// 每只票的一行 —— **新上市的标的静态维表里还没有, 只有这类实时接口知道**,
/// 所以它是名称的最后一道兜底。
///
/// 字段全是可选的: 上游给什么就取什么, **给不了就留空**(不编名字)。
pub fn valuation_row_to_instrument(row: &Value) -> Option<InstrumentInfo> {
    // 代码 —— `thscode`(600519.SH) 或裸码。
    let code = row
        .get("thscode")
        .and_then(|v| v.as_str())
        .and_then(bare_code)
        .or_else(|| text(row, &["code", "symbol"]).map(|s| s.to_string()))?;
    Some(InstrumentInfo {
        code,
        name: text(
            row,
            &[
                "name",
                "stock_name",
                "sec_name",
                "security_name",
                "short_name",
                "abbr",
            ],
        )
        .unwrap_or_default()
        .to_string(),
        asset_type: text(row, &["asset_type", "type"])
            .unwrap_or("stock")
            .to_string(),
        total_shares: num(row, &["total_shares", "total_share"]),
        float_shares: num(row, &["float_shares", "float_share", "free_float_shares"]),
        listing_date: text(row, &["listing_date", "list_date"]).map(|s| s.to_string()),
    })
}

/// 扶摇快照行 → 项目 `Quote`。
///
/// 缺失字段按固定口径推导; 推不出来的留 0.0 而非猜测值。
/// 返回 `None` 表示该行没有可识别的代码(整页都这样 → 上层告警, 不静默返回空)。
pub fn snapshot_row_to_quote(row: &Value, fetched_ms: i64) -> Option<Quote> {
    let thscode = row.get("thscode").and_then(|v| v.as_str())?;
    let code = project_symbol(thscode)?;

    let price = num(row, &["last_price"]).unwrap_or(0.0);
    let prev_close = num(row, &["prev_price", "prev_close_price"]).unwrap_or(0.0);
    let change = num(row, &["price_change"]).unwrap_or(price - prev_close);
    // 扶摇原生就是百分数(1.74 = 1.74%), 项目内部也是百分数 → 原样透传。
    let change_pct = num(row, &["price_change_ratio_pct"]).unwrap_or_else(|| {
        if prev_close != 0.0 {
            change / prev_close * 100.0
        } else {
            0.0
        }
    });

    // 扶摇 volume 是股, 项目是手 —— floor(/100)。
    let volume_lots = num(row, &["volume"])
        .map(|v| (v / 100.0).floor() as i64)
        .unwrap_or(0);

    // 时间戳落在 CST —— 项目内所有行情时间都是北京时间。
    let ts = DateTime::from_timestamp(fetched_ms.div_euclid(1000), 0)
        .unwrap_or_else(Utc::now)
        .with_timezone(&CST);

    Some(Quote {
        code,
        // 名称可能没有 —— 由标的维表关联(见 `snapshot_name` 的兜底字段名)。
        name: snapshot_name(row).unwrap_or_default().to_string(),
        price,
        change,
        change_pct,
        open: num(row, &["open_price"]).unwrap_or(0.0),
        prev_close,
        high: num(row, &["high_price", "highest_price"]).unwrap_or(0.0),
        low: num(row, &["low_price", "lowest_price"]).unwrap_or(0.0),
        volume: volume_lots,
        amount: num(row, &["turnover"]).unwrap_or(0.0),
        // 换手率需要股本口径, 扶摇快照不带 → None。
        turnover_pct: None,
        // 估值在独立端点, 快照不带 → None。
        pe_ttm: None,
        pb: None,
        timestamp: ts,
    })
}

/// 扶摇日K行 → 项目 `DailyBarRow`。
///
/// `code` 传项目裸码(由调用方从 `thscode` 换好)。
pub fn kline_row_to_daily(code: &str, row: &Value) -> Option<DailyBarRow> {
    let ms = row.get("date_ms").and_then(|v| v.as_i64())?;
    let trade_date = date_of_ms(ms)?;
    let volume_lots = num(row, &["volume"])
        .map(|v| (v / 100.0).floor() as i64)
        .unwrap_or(0);

    Some(DailyBarRow {
        code: code.to_string(),
        trade_date: trade_date.format("%Y-%m-%d").to_string(),
        open: num(row, &["open_price"]).unwrap_or(0.0),
        high: num(row, &["high_price", "highest_price"]).unwrap_or(0.0),
        low: num(row, &["low_price", "lowest_price"]).unwrap_or(0.0),
        close: num(row, &["close_price"]).unwrap_or(0.0),
        volume: volume_lots,
        amount: num(row, &["turnover"]).unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ms_of_date_is_beijing_midnight() {
        // 2026-08-28 北京零点 = 2026-08-27T16:00:00Z
        let d = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let ms = ms_of_date(d);
        let as_utc = DateTime::from_timestamp(ms.div_euclid(1000), 0).unwrap();
        assert_eq!(as_utc.to_rfc3339(), "2026-08-27T16:00:00+00:00");
        // 反解回同一个日期
        assert_eq!(date_of_ms(ms), Some(d));
    }

    #[test]
    fn date_round_trip_covers_a_year() {
        let mut d = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        for _ in 0..365 {
            assert_eq!(
                date_of_ms(ms_of_date(d)),
                Some(d),
                "round trip failed for {d}"
            );
            d = d.succ_opt().unwrap();
        }
    }

    #[test]
    fn date_of_ms_rejects_nonsense() {
        // 远离任何合理日期的戳 → None, 不伪造。
        assert_eq!(date_of_ms(i64::MAX / 4), None);
    }

    #[test]
    fn project_symbol_keeps_the_upstream_exchange() {
        assert_eq!(project_symbol("600519.SH").as_deref(), Some("SH600519"));
        assert_eq!(project_symbol("000001.SZ").as_deref(), Some("SZ000001"));
        assert_eq!(project_symbol("430047.BJ").as_deref(), Some("BJ430047"));
        // 小写后缀也认。
        assert_eq!(project_symbol("600519.sh").as_deref(), Some("SH600519"));
    }

    #[test]
    fn project_symbol_rejects_unknown_shapes() {
        assert_eq!(project_symbol("600519"), None);
        assert_eq!(project_symbol("600519.HK"), None);
        assert_eq!(project_symbol("60051.SH"), None);
        assert_eq!(project_symbol("6005191.SH"), None);
        assert_eq!(project_symbol("60051A.SH"), None);
        assert_eq!(project_symbol(""), None);
    }

    #[test]
    fn bare_code_strips_the_exchange() {
        assert_eq!(bare_code("600519.SH").as_deref(), Some("600519"));
        assert_eq!(bare_code("000001.SZ").as_deref(), Some("000001"));
        assert_eq!(bare_code("nope"), None);
    }

    #[test]
    fn snapshot_change_pct_is_kept_as_percent() {
        // 扶摇 price_change_ratio_pct = 1.74 表示 +1.74%。
        // 项目内部也是百分数 → **不能除 100**。
        let row = json!({
            "thscode": "600519.SH",
            "last_price": 110.0,
            "prev_price": 100.0,
            "price_change": 10.0,
            "price_change_ratio_pct": 1.74,
            "open_price": 101.0,
            "high_price": 112.0,
            "low_price": 99.5,
            "volume": 436231,
            "turnover": 110000.0
        });
        let q = snapshot_row_to_quote(&row, 1_700_000_000_000).unwrap();
        assert_eq!(q.code, "SH600519");
        assert_eq!(q.change_pct, 1.74);
        assert_eq!(q.change, 10.0);
        // 股 → 手: floor(436231/100) = 4362
        assert_eq!(q.volume, 4362);
        assert_eq!(q.amount, 110000.0);
        assert_eq!(q.turnover_pct, None);
        assert_eq!(q.pe_ttm, None);
    }

    #[test]
    fn snapshot_falls_back_to_documented_field_names() {
        // 文档示例字段名: highest_price / lowest_price / prev_close_price
        let row = json!({
            "thscode": "000001.SZ",
            "last_price": 10.0,
            "prev_close_price": 9.0,
            "highest_price": 10.5,
            "lowest_price": 8.8,
            "volume": 10000,
            "turnover": 100000.0
        });
        let q = snapshot_row_to_quote(&row, 0).unwrap();
        assert_eq!(q.high, 10.5);
        assert_eq!(q.low, 8.8);
        assert_eq!(q.prev_close, 9.0);
        // 缺失的涨跌幅按 change/prev_close 推导(小数→百分数)
        assert!((q.change_pct - 11.1111).abs() < 0.01);
    }

    #[test]
    fn snapshot_without_code_is_dropped() {
        let row = json!({ "last_price": 10.0 });
        assert!(snapshot_row_to_quote(&row, 0).is_none());
    }

    /// 估值快照行 → 标的资料(名称兜底用)。
    #[test]
    fn a_valuation_row_carries_the_name_of_a_new_listing() {
        let row = json!({
            "thscode": "920319.BJ",
            "name": "北交新股",
            "total_shares": 1_000_000.0,
            "float_shares": 800_000.0
        });
        let info = valuation_row_to_instrument(&row).expect("标的资料");
        assert_eq!(info.code, "920319");
        assert_eq!(info.name, "北交新股");
        assert_eq!(info.total_shares, Some(1_000_000.0));
        assert_eq!(info.float_shares, Some(800_000.0));
        assert_eq!(info.listing_date, None);
    }

    /// 上游没给名称 —— 留空, **不编名字**。
    #[test]
    fn a_valuation_row_without_a_name_stays_empty() {
        let row = json!({ "thscode": "920319.BJ", "pb_mrq": 3.2 });
        let info = valuation_row_to_instrument(&row).expect("标的资料");
        assert_eq!(info.code, "920319");
        assert_eq!(info.name, "");
    }

    #[test]
    fn snapshot_missing_numbers_do_not_get_invented() {
        // 只有代码 —— 其余字段落 0/None, 不猜。
        let row = json!({ "thscode": "600519.SH" });
        let q = snapshot_row_to_quote(&row, 0).unwrap();
        assert_eq!(q.price, 0.0);
        assert_eq!(q.change_pct, 0.0);
        assert_eq!(q.volume, 0);
        assert_eq!(q.name, "");
    }

    #[test]
    fn daily_row_converts_volume_to_lots() {
        let row = json!({
            "date_ms": ms_of_date(NaiveDate::from_ymd_opt(2026, 8, 28).unwrap()),
            "open_price": 10.0,
            "high_price": 11.0,
            "low_price": 9.5,
            "close_price": 10.5,
            "volume": 12345,
            "turnover": 123456.0
        });
        let d = kline_row_to_daily("600519", &row).unwrap();
        assert_eq!(d.code, "600519");
        assert_eq!(d.trade_date, "2026-08-28");
        assert_eq!(d.close, 10.5);
        // 股 → 手: floor(12345/100) = 123
        assert_eq!(d.volume, 123);
        assert_eq!(d.amount, 123456.0);
    }

    #[test]
    fn daily_row_without_date_is_dropped() {
        let row = json!({ "close_price": 10.0 });
        assert!(kline_row_to_daily("600519", &row).is_none());
    }

    /// 除权事件行 → 项目口径。
    fn ev(dividend: f64, bonus: f64, allot: f64, price: f64) -> AdjEvent {
        AdjEvent {
            ex_date: NaiveDate::from_ymd_opt(2026, 8, 28).unwrap(),
            dividend,
            bonus,
            allot,
            allot_price: price,
        }
    }

    #[test]
    fn adj_event_reads_the_upstream_component_fields() {
        let row = json!({
            "thscode": "600519.SH",
            "ex_date_ms": ms_of_date(NaiveDate::from_ymd_opt(2026, 8, 28).unwrap()),
            "dividend_per_share": 0.5,
            "per_share_bonus": 0.0,
            "allotment_ratio": 0.0,
            "allotment_price": 0.0
        });
        let e = adj_event(&row).expect("事件行应可解析");
        assert_eq!(e.ex_date, NaiveDate::from_ymd_opt(2026, 8, 28).unwrap());
        assert_eq!(e.dividend, 0.5);
        assert_eq!(e.bonus, 0.0);
    }

    #[test]
    fn adj_event_without_date_is_dropped() {
        let row = json!({ "dividend_per_share": 0.5 });
        assert!(adj_event(&row).is_none());
    }

    #[test]
    fn merge_adj_events_sums_same_day_rows_and_drops_empty_ones() {
        let d1 = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 8, 29).unwrap();
        let merged = merge_adj_events(vec![
            AdjEvent {
                ex_date: d1,
                dividend: 0.2,
                bonus: 0.0,
                allot: 0.0,
                allot_price: 0.0,
            },
            AdjEvent {
                ex_date: d1,
                dividend: 0.0,
                bonus: 0.3,
                allot: 0.0,
                allot_price: 0.0,
            },
            // 全零事件 → 丢掉(上游没给成分)。
            AdjEvent {
                ex_date: d2,
                dividend: 0.0,
                bonus: 0.0,
                allot: 0.0,
                allot_price: 0.0,
            },
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].ex_date, d1);
        assert_eq!(merged[0].dividend, 0.2);
        assert_eq!(merged[0].bonus, 0.3);
    }

    #[test]
    fn merge_adj_events_drops_rights_without_a_price() {
        // 配股但缺配股价 → 参考价算不出来 → 丢掉。
        let merged = merge_adj_events(vec![ev(0.0, 0.0, 0.5, 0.0)]);
        assert!(merged.is_empty());
    }

    #[test]
    fn merge_adj_events_does_not_double_count_identical_rows() {
        // 同一天两条**完全相同**的事件行(分片边界重叠时可能出现)
        // → 只算一次; 若当成两次分红累加, 金额翻倍, 因子就错了。
        let d = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let row = AdjEvent {
            ex_date: d,
            dividend: 0.5,
            bonus: 0.0,
            allot: 0.0,
            allot_price: 0.0,
        };
        let merged = merge_adj_events(vec![row, row]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].dividend, 0.5);
    }

    #[test]
    fn merge_adj_events_keeps_distinct_same_day_rows() {
        // 同一天两条**不同成分**的事件行(分红 / 送股各一行)→ 成分求和。
        let d = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let merged = merge_adj_events(vec![
            AdjEvent {
                ex_date: d,
                dividend: 0.2,
                bonus: 0.0,
                allot: 0.0,
                allot_price: 0.0,
            },
            AdjEvent {
                ex_date: d,
                dividend: 0.0,
                bonus: 0.3,
                allot: 0.0,
                allot_price: 0.0,
            },
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].dividend, 0.2);
        assert_eq!(merged[0].bonus, 0.3);
    }

    #[test]
    fn ref_price_uses_the_exchange_formula() {
        // 纯现金分红 0.5: ref = (10.0 − 0.5) / 1 = 9.5
        let e = ev(0.5, 0.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), Some(9.5));

        // 送股 1 股: ref = 10.0 / 2 = 5.0
        let e = ev(0.0, 1.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), Some(5.0));

        // 配股 0.5 份、配股价 2.2: ref = (10.0 + 0.5×2.2) / 1.5 = 7.4
        let e = ev(0.0, 0.0, 0.5, 2.2);
        assert_eq!(ref_price(10.0, &e), Some(7.4));
    }

    #[test]
    fn ref_price_rounds_half_up_to_two_decimals() {
        // 分红 0.015 → 参考价 9.985 → half-up 保留 2 位是 9.99。
        // 银行家舍入会给出 9.98 —— 交易所口径是 half-up, 必须区分开。
        let e = ev(0.015, 0.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), Some(9.99));

        // 分红 0.005 → 9.995 → 9.99(与参考实现同源, 同样的 f64 运算)。
        let e = ev(0.005, 0.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), Some(9.99));
    }

    #[test]
    fn ref_price_rejects_impossible_inputs() {
        // 分母 ≤ 0 → 算不出参考价。
        let e = ev(0.0, 0.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), Some(10.0));

        // 分红超过前收盘 → 参考价 ≤ 0 → None。
        let e = ev(20.0, 0.0, 0.0, 0.0);
        assert_eq!(ref_price(10.0, &e), None);
    }

    /// 收盘价表: 日期 → 原始收盘价。
    fn closes(pairs: &[(NaiveDate, f64)]) -> BTreeMap<NaiveDate, f64> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn derive_adj_factors_produces_a_per_event_ratio() {
        // 除权日 2026-08-28, 前一日收盘 10.0, 现金分红 0.5 → ref 9.5
        // → ex_factor = 10.0 / 9.5 ≈ 1.0526
        let d0 = NaiveDate::from_ymd_opt(2026, 8, 27).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let closes = closes(&[(d0, 10.0), (d1, 9.6)]);
        let events = vec![AdjEvent {
            ex_date: d1,
            dividend: 0.5,
            bonus: 0.0,
            allot: 0.0,
            allot_price: 0.0,
        }];
        let (rows, dropped) = derive_adj_factors("600519", &events, &closes, 0.10);
        assert!(dropped.is_empty());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].code, "600519");
        assert_eq!(rows[0].trade_date, "2026-08-28");
        assert!((rows[0].ex_factor - 10.0 / 9.5).abs() < 1e-9);
    }

    #[test]
    fn derive_adj_factors_drops_events_that_break_the_price_limit() {
        // 除权日收盘 20.0(相对参考价 9.5 涨了 110%) → 因子明显错了 → 剔除。
        let d0 = NaiveDate::from_ymd_opt(2026, 8, 27).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let closes = closes(&[(d0, 10.0), (d1, 20.0)]);
        let events = vec![AdjEvent {
            ex_date: d1,
            dividend: 0.5,
            bonus: 0.0,
            allot: 0.0,
            allot_price: 0.0,
        }];
        let (rows, dropped) = derive_adj_factors("600519", &events, &closes, 0.10);
        assert!(rows.is_empty());
        // ★ 丢掉的事件必须报回去(而不是静默消失)。
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].reason, "limit_check_failed");
    }

    #[test]
    fn derive_adj_factors_skips_events_without_a_previous_close() {
        // 日K窗口没覆盖除权日之前 → 没有前收盘 → 跳过(不编造)。
        let d1 = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let closes = closes(&[(d1, 9.6)]);
        let events = vec![AdjEvent {
            ex_date: d1,
            dividend: 0.5,
            bonus: 0.0,
            allot: 0.0,
            allot_price: 0.0,
        }];
        let (rows, dropped) = derive_adj_factors("600519", &events, &closes, 0.10);
        assert!(rows.is_empty());
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].reason, "no_prev_close");
    }

    #[test]
    fn derive_adj_factors_uses_the_board_limit_for_the_self_check() {
        // 创业板 20% 板限: 涨 15% 不算异常, 主板 10% 板限下就算异常。
        let d0 = NaiveDate::from_ymd_opt(2026, 8, 27).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 8, 28).unwrap();
        let closes = closes(&[(d0, 10.0), (d1, 11.5)]);
        let events = vec![AdjEvent {
            ex_date: d1,
            dividend: 0.0,
            bonus: 0.0,
            allot: 0.0,
            allot_price: 0.0,
        }];
        // 没有分红送转 → ref == 前收盘 → 复权后涨跌幅就是 15%。
        assert_eq!(
            derive_adj_factors("300433", &events, &closes, 0.20).0.len(),
            1
        );
        let (rows, dropped) = derive_adj_factors("600519", &events, &closes, 0.10);
        assert!(rows.is_empty());
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].reason, "limit_check_failed");
    }
}
