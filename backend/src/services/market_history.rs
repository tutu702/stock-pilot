//! 市场看板的**历史交易日**视图。
//!
//! 看板默认看实时行情(上游快照)。用户选中某个**过去的交易日**后, 四块内容
//! 全部改从本地 `daily_metrics` 宽表取数 —— 那是日同步任务算好的每个交易日的
//! 口径(涨跌幅 / 涨跌停 / 成交额 / 换手率 / 连板)。
//!
//! ★ **口径只有一处** —— 实时路径与历史路径**只有数据源不同**:
//!   * 股票榜单复用 `models::market::rank_quotes`(同一份排序与剔除规则);
//!   * 板块聚合复用 `services::market::aggregate_boards`(同一份等权聚合);
//!   * 停牌过滤复用 `services::market::is_suspended`(与复盘的市场宽度同一把尺子)。
//!
//! ★ 指数**没有本地宽表**(本地只同步个股)⇒ 历史指数走**上游日 K**
//!   (`MarketSource::daily_bars_batch`), 结果按天缓存进 Redis
//!   (`market:index_quote:{date}`)。取不到就报错 —— **不用今天的指数冒充历史**。
//!
//! ★ **本地没有那一天 ⇒ 去数据源拿**(不是一句「没有数据」):
//!   `resolve_day` 依次走三条路 —— 本地有指标 ⇒ 用它; 本地有日线 ⇒ 本地
//!   重算那一天的指标; 本地连日线都没有 ⇒ **按天补齐**
//!   (`services::market_backfill`, 向上游批量取那天的日 K 写回本地)。
//!   只有「那天根本不是交易日」才落到**之前**最近的那个交易日。

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};
use redis::AsyncCommands;
use sqlx::{PgPool, Row};

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::market::{
    rank_quotes, DailyBarRow, IndexQuote, MarketStats, Quote, RankItem, RankResponse,
    SectorResponse, CST, ND_WINDOW,
};
use crate::services::market::{
    aggregate_boards, apply_nd_change, is_suspended, load_base_closes_at, resolve_names,
    SectorKind, SectorService,
};
use crate::state::AppState;

/// 看板的四张指数卡片。
///
/// ★ 代码与名称**写死在这里** —— 上游的实时指数集合会变, 而历史指数只能从
///   上游日 K 里取, 取不到名称。四个代码与前端占位卡一致。
pub const INDEX_CODES: [(&str, &str); 4] = [
    ("SH000001", "上证指数"),
    ("SZ399001", "深证成指"),
    ("SZ399006", "创业板指"),
    ("SH000688", "科创50"),
];

/// Redis 键前缀 —— 某个交易日的指数快照。
const INDEX_QUOTE_CACHE_PREFIX: &str = "market:index_quote";

/// 指数快照的缓存时长(秒)。历史数据不会变, 缓存只是省一次上游往返。
const INDEX_QUOTE_TTL: u64 = 86_400;

/// 指数日 K 最多允许退多少天 —— 覆盖休市, 但不许拿太老的一根冒充。
const MAX_INDEX_BAR_GAP_DAYS: i64 = 3;

/// 本地宽表覆盖的交易日。
#[derive(Debug, Clone, Default)]
pub struct TradingDays {
    /// 交易日, **新 → 旧**。
    pub days: Vec<NaiveDate>,
    /// 看板**最早能出数**的一天 —— 本地日线的第一天。
    ///
    /// ★ 不是指标宽表的第一天 —— 指标是**派生**的, 缺了可以按天重算
    ///   (`jobs::daily_metrics::rebuild_daily_metrics_for`), 所以日线覆盖
    ///   到哪天, 看板就能看哪天。
    pub earliest: Option<NaiveDate>,
    /// 指标宽表最新覆盖的一天(已经有现成口径的那一天)。
    pub latest: Option<NaiveDate>,
}

/// 一行本地宽表(指标 + 静态资料)。
#[derive(Debug, Clone)]
struct DayRow {
    /// 项目符号(`SH600519`) —— 榜单与板块聚合都用它。
    symbol: String,
    /// 标的名称(本地维表; 补不到就留空, **不编**)。
    name: String,
    open: Option<f64>,
    high: Option<f64>,
    low: Option<f64>,
    close: Option<f64>,
    prev_close: Option<f64>,
    change_pct: Option<f64>,
    amount: Option<f64>,
    volume: Option<i64>,
    turnover_pct: Option<f64>,
    limit_up: bool,
    limit_down: bool,
}

impl DayRow {
    /// 转成行情快照 —— 让 `rank_quotes` 用**同一套**排序与剔除规则。
    fn to_quote(&self, day: NaiveDate) -> Quote {
        let close = self.close.unwrap_or(0.0);
        let prev_close = self.prev_close.unwrap_or(0.0);
        Quote {
            code: self.symbol.clone(),
            name: self.name.clone(),
            price: close,
            change: close - prev_close,
            change_pct: self.change_pct.unwrap_or(0.0),
            open: self.open.unwrap_or(0.0),
            prev_close,
            high: self.high.unwrap_or(0.0),
            low: self.low.unwrap_or(0.0),
            volume: self.volume.unwrap_or(0),
            amount: self.amount.unwrap_or(0.0),
            turnover_pct: self.turnover_pct,
            pe_ttm: None,
            pb: None,
            timestamp: close_of_day(day),
        }
    }
}

/// 某个交易日的收盘时刻 —— 15:00 CST。
fn close_of_day(day: NaiveDate) -> DateTime<FixedOffset> {
    CST.from_local_datetime(&day.and_hms_opt(15, 0, 0).expect("15:00 is a valid time"))
        .single()
        .expect("a fixed offset always resolves")
}

/// 本地宽表覆盖的交易日 —— 新 → 旧。
///
/// 同时给出**最早**与**最新**的一天: 日期选择器拿它定边界, 用户就不会
/// 选到本地根本没有数据的日期。
pub async fn trading_days(db: &PgPool, limit: u32) -> AppResult<TradingDays> {
    let days: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_metrics ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(limit as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load trading days: {e}")))?;

    let earliest: Option<NaiveDate> = sqlx::query_scalar("SELECT MIN(trade_date) FROM daily_bars")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("load earliest trading day: {e}")))?;
    let latest: Option<NaiveDate> = sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_metrics")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("load latest trading day: {e}")))?;

    Ok(TradingDays {
        days,
        earliest,
        latest,
    })
}

/// 那一天在本地有没有**指标行**(指标宽表里有它 ⇒ 能出数)。
async fn has_metrics(db: &PgPool, day: NaiveDate) -> AppResult<bool> {
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM daily_metrics WHERE trade_date = $1")
            .bind(day)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("check the daily metrics: {e}")))?;
    Ok(rows > 0)
}

/// 那一天在本地有没有**日线**(有 ⇒ 指标只是没算, 可以本地重算)。
async fn has_bars(db: &PgPool, day: NaiveDate) -> AppResult<bool> {
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM daily_bars WHERE trade_date = $1")
            .bind(day)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("check the daily bars: {e}")))?;
    Ok(rows > 0)
}

/// 把请求的日期解析成一个**能出数的交易日**。
///
/// 三条路, 按代价从低到高:
///
/// 1. **本地有指标** ⇒ 就是这一天;
/// 2. **本地有日线、没有指标** ⇒ 本地重算那一天的指标(不碰上游);
/// 3. **本地连日线都没有** ⇒ **去数据源拿**(`services::market_backfill`)
///    —— 拉到了就落库并重算指标, 那天还是这一天。
///
/// ★ 只有「那天根本不是交易日」(周末/节假日)才落到**之前**最近的那个
///   交易日 —— 而且要**告诉前端**落到了哪天(`as_of`), 否则用户会读成
///   「日期没生效」。
///
/// ★ 请求日之前一天数据都没有 ⇒ 409 `data.insufficient` —— **不拿别的
///   日期冒充**。
pub async fn resolve_day(state: &AppState, requested: NaiveDate) -> AppResult<NaiveDate> {
    // 1. 指标宽表里有这一天 ⇒ 直接用。
    if has_metrics(&state.db, requested).await? {
        return Ok(requested);
    }

    // 2. 日线在, 只是指标没算 ⇒ 本地重算(不碰上游)。
    if has_bars(&state.db, requested).await? {
        crate::jobs::daily_metrics::rebuild_daily_metrics_for(&state.db, &[requested]).await?;
        if has_metrics(&state.db, requested).await? {
            return Ok(requested);
        }
    }

    // 3. 本地没有 ⇒ 问数据源要。
    match crate::services::market_backfill::ensure(state, requested).await? {
        crate::services::market_backfill::Backfill::Ready { .. } => Ok(requested),
        // 休市 ⇒ 落到之前最近的那个交易日。
        crate::services::market_backfill::Backfill::NotATradingDay => {
            nearest_served_day(&state.db, requested).await
        }
        // 还在拉 ⇒ 409 `data.syncing`, 前端轮询(别显示成「没有数据」)。
        crate::services::market_backfill::Backfill::Syncing => Err(AppError::DataSyncing(format!(
            "{requested} 的行情正在从数据源同步，稍后重试"
        ))),
        crate::services::market_backfill::Backfill::Failed(msg) => {
            Err(AppError::DataInsufficient(msg))
        }
    }
}

/// 不晚于请求日的、最近一个**能出数**的日子(休市时用)。
async fn nearest_served_day(db: &PgPool, requested: NaiveDate) -> AppResult<NaiveDate> {
    let day: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_metrics WHERE trade_date <= $1")
            .bind(requested)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("resolve trading day: {e}")))?;

    if let Some(day) = day {
        return Ok(day);
    }

    // 说清楚**本地覆盖到哪天** —— 只写「请先同步日线」的话, 用户会
    // 以为是同步没跑完, 而实际上是那天压根不在本地指标宽表的窗口里。
    let earliest: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MIN(trade_date) FROM daily_metrics")
            .fetch_one(db)
            .await
            .ok();
    Err(AppError::DataInsufficient(match earliest {
        Some(from) => {
            format!("本地没有 {requested} 及之前的行情数据 —— 本地指标宽表最早覆盖 {from}")
        }
        None => format!("本地没有 {requested} 及之前的行情数据 —— 本地指标宽表是空的"),
    }))
}

/// 读某个交易日的宽表行 —— 指标 + 静态资料(名称 / 行业)。
async fn load_rows(db: &PgPool, day: NaiveDate) -> AppResult<Vec<DayRow>> {
    let rows = sqlx::query(
        "SELECT m.code,
                COALESCE(p.name, '')        AS name,
                m.open::float8              AS open,
                m.high::float8              AS high,
                m.low::float8               AS low,
                m.close::float8             AS close,
                m.prev_close::float8        AS prev_close,
                m.change_pct::float8        AS change_pct,
                m.amount::float8            AS amount,
                m.volume                    AS volume,
                m.turnover_pct::float8      AS turnover_pct,
                m.limit_up                  AS limit_up,
                m.limit_down                AS limit_down
         FROM daily_metrics m
         LEFT JOIN instrument_profile p ON p.code = m.code
         WHERE m.trade_date = $1",
    )
    .bind(day)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load daily metrics: {e}")))?;

    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let bare: String = r.get("code");
            // 裸码 → 项目符号(`600519` → `SH600519`)。认不出来的行丢掉 ——
            // 榜单与板块聚合都以项目符号为键。
            let symbol = match crate::models::codes::normalize(&bare) {
                Some(code) => code.symbol,
                None => return None,
            };
            Some(DayRow {
                symbol,
                name: r.get::<String, _>("name"),
                open: r.get::<Option<f64>, _>("open"),
                high: r.get::<Option<f64>, _>("high"),
                low: r.get::<Option<f64>, _>("low"),
                close: r.get::<Option<f64>, _>("close"),
                prev_close: r.get::<Option<f64>, _>("prev_close"),
                change_pct: r.get::<Option<f64>, _>("change_pct"),
                amount: r.get::<Option<f64>, _>("amount"),
                volume: r.get::<Option<i64>, _>("volume"),
                turnover_pct: r.get::<Option<f64>, _>("turnover_pct"),
                limit_up: r.get::<bool, _>("limit_up"),
                limit_down: r.get::<bool, _>("limit_down"),
            })
        })
        .collect())
}

/// 某个交易日的全市场统计 —— 涨跌家数 / 涨跌停 / 成交额。
///
/// 口径:
///   * **停牌股不计入**(与复盘的市场宽度同一把尺子: `services::market::is_suspended`);
///   * 涨跌平用 ±0.05 个百分点的死区(与上游实时统计同口径);
///   * 涨跌停用 `daily_metrics` 的**布尔** —— 它按 `services::backtest::rules`
///     的涨跌停价算的, 比「涨跌幅接近板���」的近似准。
pub async fn stats(db: &PgPool, day: NaiveDate) -> AppResult<MarketStats> {
    let rows = load_rows(db, day).await?;
    let traded: Vec<&DayRow> = rows
        .iter()
        .filter(|r| !is_suspended(r.volume, r.change_pct))
        .collect();

    let mut advance = 0u32;
    let mut decline = 0u32;
    let mut flat = 0u32;
    let mut limit_up = 0u32;
    let mut limit_down = 0u32;
    let mut total_amount = 0.0f64;
    for row in &traded {
        let pct = row.change_pct.unwrap_or(0.0);
        if pct > 0.05 {
            advance += 1;
        } else if pct < -0.05 {
            decline += 1;
        } else {
            flat += 1;
        }
        if row.limit_up {
            limit_up += 1;
        }
        if row.limit_down {
            limit_down += 1;
        }
        total_amount += row.amount.unwrap_or(0.0);
    }

    let count = traded.len() as f64;
    Ok(MarketStats {
        advance,
        decline,
        limit_up,
        limit_down,
        flat,
        total_amount,
        avg_amount: if count > 0.0 {
            total_amount / count
        } else {
            0.0
        },
        timestamp: close_of_day(day),
    })
}

/// 某个交易日的股票榜单 —— 排序复用 `models::market::rank_quotes`。
pub async fn ranking(
    db: &PgPool,
    day: NaiveDate,
    rank_type: &str,
    limit: u32,
) -> AppResult<RankResponse> {
    let rows = load_rows(db, day).await?;
    let quotes: Vec<Quote> = rows.iter().map(|r| r.to_quote(day)).collect();

    // 排序与剔除(排序键缺失的不进榜)与实时路径同一份实现。
    let mut items: Vec<RankItem> = rank_quotes(&quotes, rank_type, limit);

    // N 日涨跌幅 —— 基准是**那一天**之前第 N 个交易日的收盘价。
    let bases = load_base_closes_at(db, &items, day).await;
    apply_nd_change(&mut items, &bases);

    Ok(RankResponse {
        rank_type: match rank_type {
            "gainers" | "losers" | "amount" | "volume" | "turnover" => rank_type.to_string(),
            _ => "gainers".to_string(),
        },
        items,
        as_of: close_of_day(day),
        nd_window: ND_WINDOW,
    })
}

/// 某个交易日的板块涨幅榜。
///
/// 板块**成分**沿用实时路径的那份分类(上游的申万 universe, 拿不到时退回
/// 本地维表的申万一级行业)—— 分类很少变, 用同一份分类, 「今天」与「那天」
/// 的板块榜单才可比。涨跌幅来自本地宽表。
pub async fn sectors(
    state: &AppState,
    day: NaiveDate,
    kind: SectorKind,
    limit: u32,
    redis: Option<&mut redis::aio::ConnectionManager>,
) -> AppResult<SectorResponse> {
    let mut redis = redis;
    let svc = SectorService {
        resolver: &state.data_sources,
        db: &state.db,
        instruments: &state.instruments,
    };
    let boards = svc.boards(redis.as_deref_mut()).await?;

    let rows = load_rows(&state.db, day).await?;
    // 每个标的的涨跌幅 —— 与上游 `market_changes()` 同一形状(symbol → 名称 + 涨跌幅)。
    let changes: HashMap<String, (String, f64)> = rows
        .iter()
        .filter_map(|r| {
            r.change_pct
                .map(|pct| (r.symbol.clone(), (r.name.clone(), pct)))
        })
        .collect();

    // 聚合与实时路径共用同一份实现(等权平均 + 最强成分领涨)。
    let mut items = aggregate_boards(kind, limit, &boards, &changes);

    // 领涨股的名字同样可能缺 —— 与实时路径走同一套解析(维表 → 内存索引 → 上游)。
    let leader_symbols: Vec<String> = items
        .iter()
        .filter_map(|r| r.leader.as_ref().map(|l| l.code.clone()))
        .collect();
    if !leader_symbols.is_empty() {
        let names = resolve_names(
            &state.db,
            state.instruments.as_ref(),
            &state.data_sources,
            redis,
            &leader_symbols,
        )
        .await;
        for row in items.iter_mut() {
            let Some(leader) = row.leader.as_mut() else {
                continue;
            };
            if !leader.name.trim().is_empty() {
                continue;
            }
            if let Some(code) = crate::models::codes::normalize(&leader.code) {
                if let Some(name) = names.get(&code.bare) {
                    leader.name = name.clone();
                }
            }
        }
    }

    Ok(SectorResponse {
        kind: kind.as_str().to_string(),
        items,
        as_of: close_of_day(day),
    })
}

/// 某个交易日的指数收盘 —— 走**上游日 K**。
///
/// 本地宽表只有个股, 没有指数 ⇒ 历史指数只能问上游(`Dataset::DailyBars`)。
/// 结果按天缓存(`market:index_quote:{date}`), 取不到就报错 ——
/// **不用今天的指数冒充历史**。
pub async fn indices(state: &AppState, day: NaiveDate) -> AppResult<Vec<IndexQuote>> {
    let mut redis = state.redis.clone();
    let cache_key = format!("{INDEX_QUOTE_CACHE_PREFIX}:{day}");

    // 1. 缓存。
    if let Some(conn) = redis.as_mut() {
        if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
            if let Ok(items) = serde_json::from_str::<Vec<IndexQuote>>(&json) {
                return Ok(items);
            }
        }
    }

    // 2. 上游日 K —— 指数的代码与名称写死在 `INDEX_CODES` 里。
    let source = state
        .data_sources
        .resolve_required(Dataset::DailyBars)
        .await?;
    let symbols: Vec<String> = INDEX_CODES
        .iter()
        .map(|(code, _)| code.to_string())
        .collect();
    let rows = source.daily_bars_batch(&symbols, bar_count(day)).await?;
    let items = build_index_quotes(&rows, day);

    // 3. 缓存。
    if let Some(conn) = redis.as_mut() {
        if let Ok(payload) = serde_json::to_string(&items) {
            let _: redis::RedisResult<()> = conn.set_ex(&cache_key, payload, INDEX_QUOTE_TTL).await;
        }
    }
    Ok(items)
}

/// 上游日 K 要取多少根 —— 自然日 → 交易日的粗算。
///
/// 一年约 243 个交易日 / 365 个自然日 ≈ 0.67; 留 20% 余量覆盖停牌与节假日。
fn bar_count(day: NaiveDate) -> u32 {
    let today = chrono::Utc::now().with_timezone(&CST).date_naive();
    let days = (today - day).num_days().max(0) as f64;
    ((days * 0.8) as u32).saturating_add(10).min(1200)
}

/// 从上游的日 K 里挑出某个交易日的指数收盘 —— **纯函数**。
///
/// 涨跌 = 当日收盘 − 前一根收盘; 涨跌幅 = 涨跌 ÷ 前收盘。
/// 上游那天没有 bar ⇒ 取**不晚于**那天的最后一根, 但**只在很近的几天内**:
/// 差得远(上游的历史断档)就**不给这一张** —— 拿十几天前的收盘冒充那天
/// 的指数, 比空着更坏。
fn build_index_quotes(rows: &[DailyBarRow], day: NaiveDate) -> Vec<IndexQuote> {
    let target = day.to_string();
    let mut out: Vec<IndexQuote> = Vec::new();

    for (symbol, name) in INDEX_CODES {
        let bare = crate::models::codes::normalize(symbol)
            .map(|c| c.bare)
            .unwrap_or_default();
        let mut series: Vec<&DailyBarRow> = rows.iter().filter(|r| r.code == bare).collect();
        if series.is_empty() {
            continue;
        }
        series.sort_by(|a, b| a.trade_date.cmp(&b.trade_date));

        let pos = series
            .iter()
            .position(|r| r.trade_date == target)
            .or_else(|| {
                // 休市 / 上游缺一天 ⇒ 退到之前最近的一根, 但不许跨太远。
                let near = series.iter().rposition(|r| r.trade_date <= target)?;
                let bar_date =
                    NaiveDate::parse_from_str(&series[near].trade_date, "%Y-%m-%d").ok()?;
                ((day - bar_date).num_days() <= MAX_INDEX_BAR_GAP_DAYS).then_some(near)
            });
        let Some(pos) = pos else {
            continue;
        };
        let close = series[pos].close;
        let prev_close = if pos > 0 {
            series.get(pos - 1).map(|b| b.close)
        } else {
            None
        };
        let change = prev_close.map(|p| close - p).unwrap_or(0.0);
        let change_pct = prev_close
            .filter(|p| *p > 0.0)
            .map(|p| change / p * 100.0)
            .unwrap_or(0.0);
        out.push(IndexQuote {
            code: symbol.to_string(),
            name: name.to_string(),
            price: close,
            change,
            change_pct,
            timestamp: close_of_day(day),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(code: &str, date: &str, close: f64) -> DailyBarRow {
        DailyBarRow {
            code: code.to_string(),
            trade_date: date.to_string(),
            open: close,
            high: close,
            low: close,
            close,
            volume: 1,
            amount: 1.0,
        }
    }

    #[test]
    fn the_index_quote_is_measured_against_the_previous_bar() {
        let rows = vec![
            bar("000001", "2026-12-08", 3600.0),
            bar("000001", "2026-12-09", 3636.0),
        ];
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let quotes = build_index_quotes(&rows, day);
        let sh = quotes
            .iter()
            .find(|q| q.code == "SH000001")
            .expect("上证指数");
        assert_eq!(sh.price, 3636.0);
        assert_eq!(sh.change, 36.0);
        assert!((sh.change_pct - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_day_without_a_bar_falls_back_to_the_last_one_before_it() {
        // 周六没有 bar ⇒ 落到周五那根。
        let rows = vec![
            bar("000001", "2026-12-08", 3600.0),
            bar("000001", "2026-12-09", 3636.0),
        ];
        let day = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let quotes = build_index_quotes(&rows, day);
        let sh = quotes
            .iter()
            .find(|q| q.code == "SH000001")
            .expect("上证指数");
        assert_eq!(sh.price, 3636.0);
    }

    #[test]
    fn an_index_without_bars_is_skipped_rather_than_faked() {
        // 上游没有这个指数的日 K ⇒ 不给这一行(前端显示占位卡),
        // 绝不用 0 冒充一个「没涨没跌」的指数。
        let rows = vec![bar("000001", "2026-12-09", 3636.0)];
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let quotes = build_index_quotes(&rows, day);
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].code, "SH000001");
    }

    #[test]
    fn a_bar_that_is_too_old_is_not_used_as_that_day() {
        // 上游的历史断档 —— 只有十几天前的一根。
        // 拿它冒充 12-09 的收盘, 比**不给这一张**更坏。
        let rows = vec![bar("000001", "2026-11-20", 3600.0)];
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let quotes = build_index_quotes(&rows, day);
        assert!(quotes.is_empty(), "断档太久 ⇒ 不给这一张指数");
    }

    #[test]
    fn a_bar_a_couple_of_days_earlier_still_counts_as_the_holiday() {
        // 休市(周五休 ⇒ 选周六/周一)⇒ 退到最近的一根是允许的。
        let rows = vec![bar("000001", "2026-12-08", 3600.0)];
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let quotes = build_index_quotes(&rows, day);
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].price, 3600.0);
    }
}
