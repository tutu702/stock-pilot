//! 看板历史视图的**按天补齐** —— 本地没有的那天, 问数据源要。
//!
//! 用户在日期选择器里选了某一天, 而本地宽表(`daily_metrics`)没有那一天
//! —— 常见的两种原因:
//!
//!   1. **今天刚过, 日更还没跑到**(本地最新的一天是昨天) —— 上游已经
//!      有那天的日线了, 只是没落库;
//!   2. **本地指标宽表的窗口没覆盖那天** —— 日线在, 但派生的指标没算。
//!
//! ★ 两种都不该让用户看到「没有数据」—— **去数据源拿**:
//!   * 日线缺 ⇒ 向上游批量取那一天(或那几天)的日 K, 写回 `daily_bars`;
//!   * 指标缺 ⇒ 用本地日线**重算**那一天的指标(`jobs::daily_metrics`)。
//!
//! 上游的批量日 K 是**按标的**的(扶摇 10 只/次), 全市场一天要 500 多次
//! 调用 —— 所以:
//!
//! * **并发**拉取(限流在 `FETCH_CONCURRENCY`);
//! * **单飞**:同一天只跑一个任务, 后到的请求等同一个任务(不重复打上游);
//! * **有截止时间**:等不到结果就回「正在同步」(409 `data.syncing`),
//!   前端轮询 —— 而不是把请求吊在那里。
//!
//! ★ 「那天不是交易日」也要**记住**(Redis)—— 否则每选一次周末就重打
//!   一次上游, 而答案(休市)永远不会变。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{Datelike, NaiveDate, Weekday};
use futures::StreamExt;
use redis::AsyncCommands;
use tokio::sync::watch;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::market::{DailyBarRow, CST};
use crate::state::AppState;

/// 上游批量日 K 的**单次代码上限** —— 扶摇是 10 只/次(实测超了报
/// 「批量历史日K每次最多 10 个代码」)。分批小一点, 并发才拉得动。
const FETCH_CHUNK: usize = 10;

/// 同时打上游的批次数。
///
/// ★ 不是越大越好 —— 上游有频控(`code=4001`), 打太狠会整轮失败。
///   6 × 10 只 ≈ 每秒 60 只, 全市场 5500 只约 90 秒。
const FETCH_CONCURRENCY: usize = 6;

/// 一批日 K 的重试次数(含第一次)。
const FETCH_ATTEMPTS: u32 = 3;

/// 重试之间的等待(乘以尝试次数)。
const FETCH_RETRY_DELAY: Duration = Duration::from_millis(500);

/// 一次请求最多等补齐多久 —— 超过就让前端「稍后重试」并继续轮询。
///
/// ★ 请求**不能吊着**:上游限流下补全市场一天要一分多钟, 挂着 60 秒的
///   请求既占着连接, 又让前端只能干等。回一个「正在同步」比吊着强 —
///   前端拿 `GET /market/history/sync` 轮询进度。
pub const BACKFILL_WAIT: Duration = Duration::from_secs(5);

/// 距今超过这个跨度**不去上游拉** —— 全市场一天的日 K 响应体太大,
/// 而且本地早就有那几天的 bars(只是没算指标, 走重算更便宜)。
const MAX_FETCH_GAP_DAYS: i64 = 400;

/// 「那天不是交易日」的缓存时长(秒) —— 30 天。
const NOT_A_TRADING_DAY_TTL: u64 = 30 * 24 * 3600;

/// 「上次拉失败」的缓存时长(秒) —— 5 分钟。
///
/// ★ 失败可能是暂时的, 但**不能**每次轮询都重打一轮上游 —— 用户
///   会看到上游被自己的轮询打满。
const FAILED_TTL: u64 = 5 * 60;

/// Redis 键前缀 —— 某个交易日的补齐结论。
const BACKFILL_CACHE_PREFIX: &str = "market:backfill";

/// 在途的补齐任务 —— 同一天只跑一个。
///
/// ★ 值是 `watch` 的发送端: 值变了(出结果了)所有等待者都醒。
static INFLIGHT: LazyLock<tokio::sync::Mutex<HashMap<NaiveDate, watch::Sender<Option<Backfill>>>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

/// 补齐的结果。
#[derive(Debug, Clone)]
pub enum Backfill {
    /// 补齐完成 —— 那天有数据, 本地已经能出数。
    Ready {
        /// 写回本地日线的行数。
        bars: u64,
    },
    /// 那天**不是交易日**(休市)—— 调用方落到之前最近的那个交易日。
    NotATradingDay,
    /// 正在拉 —— 调用方告诉用户「稍等, 马上好」。
    Syncing,
    /// 拉失败了(上游挂了 / 超出可补齐的范围)。
    Failed(String),
}

/// 那天的数据**是不是已经能出数**(指标宽表里有它)。
async fn has_metrics(state: &AppState, day: NaiveDate) -> AppResult<bool> {
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM daily_metrics WHERE trade_date = $1")
            .bind(day)
            .fetch_one(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("check the daily metrics: {e}")))?;
    Ok(rows > 0)
}

/// 那天是不是**休市**(周末, 或者已经查明是节假日)。
async fn is_closed(state: &AppState, day: NaiveDate) -> bool {
    if let Some(c) = cached_conclusion(state, day).await {
        if c.state == "closed" {
            return true;
        }
    }
    // 周末不用问上游 —— 市场不开市。
    if matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
        cache_conclusion(
            state,
            day,
            CachedConclusion {
                state: "closed".into(),
                message: String::new(),
            },
        )
        .await;
        return true;
    }
    false
}

/// 上次拉失败了吗 —— 失败了就别一直打上游。
async fn cached_failure(state: &AppState, day: NaiveDate) -> Option<String> {
    let c = cached_conclusion(state, day).await?;
    if c.state == "failed" {
        Some(c.message)
    } else {
        None
    }
}

/// 那天的补齐**进度** —— 必要时**启动**补齐, 但**不等**。
///
/// ★ 前端轮询的就是它 —— 一次轻量的请求, 回答「那天好了没」。
///   看板的四个接口因此不必吊着等(上游限流下补一天要一分多钟)。
pub async fn status_of(state: &AppState, day: NaiveDate) -> AppResult<Backfill> {
    if has_metrics(state, day).await? {
        return Ok(Backfill::Ready { bars: 0 });
    }
    if is_closed(state, day).await {
        return Ok(Backfill::NotATradingDay);
    }
    // 上次拉失败 ⇒ 不重试(前端会提示, 用户可以过几分钟再来)。
    if let Some(msg) = cached_failure(state, day).await {
        return Ok(Backfill::Failed(msg));
    }
    // 太远的日期不去上游拉。
    let today = today_cst();
    if (today - day).num_days() > MAX_FETCH_GAP_DAYS {
        return Ok(Backfill::Failed(format!(
            "本地没有 {day} 的行情，且该日期距今超过 {MAX_FETCH_GAP_DAYS} 天，不做按天补齐"
        )));
    }
    // 启动(或加入)补齐任务。
    let rx = spawn_or_join(state.clone(), day).await;
    if let Some(done) = rx.borrow().clone() {
        return Ok(done);
    }
    Ok(Backfill::Syncing)
}

/// 让某一天**能出数** —— 本地没有就问数据源要。
///
/// 返回 `Syncing` 表示「还没好, 但已经在拉了」—— 调用方应当回 409
/// `data.syncing`, 让前端轮询, 而不是回一个「没有数据」。
pub async fn ensure(state: &AppState, day: NaiveDate) -> AppResult<Backfill> {
    // 1. 本地已经有了。
    if has_metrics(state, day).await? {
        return Ok(Backfill::Ready { bars: 0 });
    }

    // 2. 已经知道那天休市 ⇒ 直接落回上一个交易日(别再打上游)。
    if is_closed(state, day).await {
        return Ok(Backfill::NotATradingDay);
    }

    // 2b. 上次拉失败 ⇒ 不重试(否则前端每次轮询都打一轮上游)。
    if let Some(msg) = cached_failure(state, day).await {
        return Ok(Backfill::Failed(msg));
    }

    // 3. 太远的日期不去上游拉(本地早就有那几天的日线)。
    let today = today_cst();
    if (today - day).num_days() > MAX_FETCH_GAP_DAYS {
        return Ok(Backfill::Failed(format!(
            "本地没有 {day} 的行情，且该日期距今超过 {MAX_FETCH_GAP_DAYS} 天，不做按天补齐"
        )));
    }

    // 4. 加入(或发起)补齐任务, 等它出结果。
    let rx = spawn_or_join(state.clone(), day).await;
    wait_for(rx, BACKFILL_WAIT).await
}

/// 加入在途任务, 没有就发起一个。
///
/// ★ 单飞:同一天的并发请求共享**同一个**任务 —— 四块看板各发一次
///   请求, 上游只会被打一遍。
async fn spawn_or_join(state: AppState, day: NaiveDate) -> watch::Receiver<Option<Backfill>> {
    let mut map = INFLIGHT.lock().await;
    if let Some(tx) = map.get(&day) {
        return tx.subscribe();
    }
    let (tx, rx) = watch::channel(None);
    map.insert(day, tx.clone());
    drop(map);

    tokio::spawn(async move {
        let result = run(&state, day).await;
        let _ = tx.send(Some(result));
        // 出结果了就注销 —— 之后的请求会先在库里看到那天的数据,
        // 不会再来打上游(休市的那天有 Redis 的结论兜着)。
        INFLIGHT.lock().await.remove(&day);
    });
    rx
}

/// 等补齐出结果 —— 到点还没好就说「正在同步」。
async fn wait_for(
    mut rx: watch::Receiver<Option<Backfill>>,
    budget: Duration,
) -> AppResult<Backfill> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if let Some(done) = rx.borrow().clone() {
            return Ok(done);
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(Backfill::Syncing);
        }
        if tokio::time::timeout(remaining, rx.changed()).await.is_err() {
            // 到点了还没出结果 —— 任务还在跑, 但这一次不等了。
            return Ok(Backfill::Syncing);
        }
    }
}

/// 补齐的正文 —— 拉日线 → 写库 → 重算那一天的指标。
async fn run(state: &AppState, day: NaiveDate) -> Backfill {
    match fetch_and_store(state, day).await {
        Ok(Fetched::Bars { bars }) => Backfill::Ready { bars },
        Ok(Fetched::NotATradingDay) => {
            cache_conclusion(
                state,
                day,
                CachedConclusion {
                    state: "closed".into(),
                    message: String::new(),
                },
            )
            .await;
            Backfill::NotATradingDay
        }
        Err(e) => {
            tracing::warn!(err = %e, day = %day, "the per-day backfill failed");
            // ★ 失败也**记住** —— 不然前端每次轮询都会重打一轮上游。
            cache_conclusion(
                state,
                day,
                CachedConclusion {
                    state: "failed".into(),
                    message: e.to_string(),
                },
            )
            .await;
            Backfill::Failed(e.to_string())
        }
    }
}

/// 拉取的结果。
enum Fetched {
    /// 拉到那几天的日线了。
    Bars { bars: u64 },
    /// 上游没有那天的 bar —— 那天不是交易日(或上游没收录)。
    NotATradingDay,
}

/// 真的去上游拉那一天(以及它前后几天)的日 K, 写回本地, 再重算指标。
async fn fetch_and_store(state: &AppState, day: NaiveDate) -> AppResult<Fetched> {
    let source = state
        .data_sources
        .resolve_required(Dataset::DailyBars)
        .await?;

    // 宇宙 —— 本地维表(全市场标的)。维表是同步时写的, 一行一只。
    let codes: Vec<String> =
        sqlx::query_scalar("SELECT code FROM instrument_profile ORDER BY code")
            .fetch_all(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("backfill: load the universe: {e}")))?;
    if codes.is_empty() {
        return Err(AppError::Internal(
            "backfill: the instrument table is empty".into(),
        ));
    }
    let symbols: Vec<String> = codes
        .iter()
        .map(|c| format!("{}{}", crate::models::codes::exchange_of(c), c))
        .collect();

    // 取多少根 bar —— 覆盖「那天 → 今天」这一段(按自然日粗算, 留余量)。
    let count = bar_window(day);
    let chunks: Vec<Vec<String>> = symbols.chunks(FETCH_CHUNK).map(|c| c.to_vec()).collect();

    tracing::info!(
        day = %day,
        symbols = symbols.len(),
        chunks = chunks.len(),
        count,
        "backfilling one day from the upstream"
    );

    let fetched: Vec<AppResult<Vec<DailyBarRow>>> =
        futures::stream::iter(chunks.into_iter().map(|chunk| {
            let source = source.clone();
            async move { fetch_with_retry(source, chunk, count).await }
        }))
        .buffer_unordered(FETCH_CONCURRENCY)
        .collect()
        .await;
    let fetched_at = std::time::Instant::now();

    let mut rows: Vec<DailyBarRow> = Vec::new();
    let mut failed = 0usize;
    for chunk in fetched {
        match chunk {
            Ok(mut got) => rows.append(&mut got),
            Err(e) => {
                failed += 1;
                tracing::warn!(err = %e, "backfill: a daily-bars batch failed");
            }
        }
    }
    // ★ **缺一批就是缺一天** —— 半天的行情算出来的涨跌家数是错的,
    //   而看板不会报错(数字看着挺正常)。宁可这天没有, 也不能是错的。
    if failed > 0 {
        return Err(AppError::UpstreamTickflow);
    }
    tracing::info!(
        day = %day,
        rows = rows.len(),
        elapsed = ?fetched_at.elapsed(),
        "the upstream daily bars arrived"
    );

    // 上游没有那天的 bar ⇒ 那天不是交易日(休市)。
    let target = day.to_string();
    if !rows.iter().any(|r| r.trade_date == target) {
        return Ok(Fetched::NotATradingDay);
    }

    // 只写**本地缺的那几天** —— 上游回的是一大段窗口, 整段重写既慢又
    // 会无谓地顶掉数据代次。窗口取「那天往前 10 天」—— 覆盖上一个
    // 交易日(周末/长假最多隔 10 天), 免得 prev_close 落空。
    let from = day - chrono::Duration::days(10);
    let present = present_pairs(&state.db, from, day).await?;
    let wanted: Vec<DailyBarRow> = rows
        .into_iter()
        .filter(|r| {
            let Ok(d) = NaiveDate::parse_from_str(&r.trade_date, "%Y-%m-%d") else {
                return false;
            };
            d >= from && d <= day && !present.contains(&(r.code.clone(), d))
        })
        .collect();

    let bars: Vec<crate::services::strategy::data::DailyBar> = wanted
        .iter()
        .filter_map(|r| {
            let trade_date = NaiveDate::parse_from_str(&r.trade_date, "%Y-%m-%d").ok()?;
            Some(crate::services::strategy::data::DailyBar {
                code: r.code.clone(),
                trade_date,
                open: r.open,
                high: r.high,
                low: r.low,
                close: r.close,
                volume: r.volume,
                amount: r.amount,
            })
        })
        .collect();
    let written = crate::services::strategy::data::upsert_daily_bars(&state.db, &bars).await?;

    // ★ 指标宽表是**派生**的 —— bars 落了不算完, 指标也要算出来,
    //   否则看板按日期取数仍然是空的。
    crate::jobs::daily_metrics::rebuild_daily_metrics_for(&state.db, &[day]).await?;

    // 日线变了 ⇒ 数据代次变了(缓存键 / 单飞键都建在它上面)。
    if written > 0 {
        if let Err(e) = crate::repositories::dataset_revision::bump(
            &state.db,
            crate::repositories::dataset_revision::DAILY_BARS,
            "market_backfill",
        )
        .await
        {
            tracing::warn!(err = %e, "bumping the daily_bars revision failed");
        }
    }

    tracing::info!(day = %day, bars = written, "the day was backfilled");
    Ok(Fetched::Bars { bars: written })
}

/// 取一批日 K —— 失败重试两次。
///
/// ★ 上游偶发抖动是常态(几百次调用里总有一次超时)。重试仍失败就
///   让**整天**失败(宁可没有, 不能是错的)。
async fn fetch_with_retry(
    source: Arc<dyn crate::adapters::provider::MarketSource>,
    chunk: Vec<String>,
    count: u32,
) -> AppResult<Vec<DailyBarRow>> {
    let mut last: Option<AppError> = None;
    for attempt in 1..=FETCH_ATTEMPTS {
        match source.daily_bars_batch(&chunk, count).await {
            Ok(rows) => return Ok(rows),
            Err(e) => {
                tracing::warn!(err = %e, attempt, "backfill: a daily-bars batch failed — retrying");
                last = Some(e);
                if attempt < FETCH_ATTEMPTS {
                    tokio::time::sleep(FETCH_RETRY_DELAY * attempt).await;
                }
            }
        }
    }
    Err(last.unwrap_or(AppError::UpstreamTickflow))
}

/// 本地**已有**的 (代码, 日子) 对 —— 只补缺的那些。
async fn present_pairs(
    db: &sqlx::PgPool,
    from: NaiveDate,
    to: NaiveDate,
) -> AppResult<HashSet<(String, NaiveDate)>> {
    let rows: Vec<(String, NaiveDate)> = sqlx::query_as(
        "SELECT code, trade_date FROM daily_bars WHERE trade_date BETWEEN $1 AND $2",
    )
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("backfill: load the local bars: {e}")))?;
    Ok(rows.into_iter().collect())
}

/// 取多少根 bar —— 覆盖「那天 → 今天」这一段。
///
/// 自然日 → 交易日的粗算(一年约 243 个交易日 / 365 个自然日 ≈ 0.67),
/// 留 20% 余量覆盖停牌与节假日。上限 1200 根(约五年)。
fn bar_window(day: NaiveDate) -> u32 {
    let today = today_cst();
    let days = (today - day).num_days().max(0) as f64;
    ((days * 0.8) as u32).saturating_add(10).min(1200)
}

/// 服务端的「今天」(CST)。
fn today_cst() -> NaiveDate {
    chrono::Utc::now().with_timezone(&CST).date_naive()
}

/// 记在 Redis 里的那天的结论。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CachedConclusion {
    /// `closed`(休市) · `failed`(拉失败)。
    state: String,
    /// 失败时的原因。
    #[serde(default)]
    message: String,
}

/// 那天的结论(Redis 缓存) —— 记了就别再打上游。
async fn cached_conclusion(state: &AppState, day: NaiveDate) -> Option<CachedConclusion> {
    let mut redis = state.redis.clone();
    let conn = redis.as_mut()?;
    let key = format!("{BACKFILL_CACHE_PREFIX}:{day}");
    let raw: Option<String> = conn.get(&key).await.unwrap_or(None);
    let raw = raw?;
    serde_json::from_str(&raw).ok()
}

/// 记住那天的结论。
///
/// ★ 缓存故障**不许**变成故障 —— Redis 写不进去就当没记(下次多打一次
///   上游而已), 不许把看板带崩。
async fn cache_conclusion(state: &AppState, day: NaiveDate, conclusion: CachedConclusion) {
    let ttl = match conclusion.state.as_str() {
        // 休市是**永远**的结论 —— 记一个月。
        "closed" => NOT_A_TRADING_DAY_TTL,
        // 失败可能是暂时的 —— 记五分钟就够, 免得一直打上游。
        _ => FAILED_TTL,
    };
    let mut redis = state.redis.clone();
    let Some(conn) = redis.as_mut() else {
        return;
    };
    let key = format!("{BACKFILL_CACHE_PREFIX}:{day}");
    if let Ok(payload) = serde_json::to_string(&conclusion) {
        let _: redis::RedisResult<()> = conn.set_ex(&key, payload, ttl).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_window_covers_the_gap() {
        let today = today_cst();
        // 昨天 ⇒ 至少 10 根(覆盖上一个交易日 + 余量)。
        assert!(bar_window(today - chrono::Duration::days(1)) >= 10);
        // 半年前 ⇒ 根数随跨度增长。
        let far = bar_window(today - chrono::Duration::days(180));
        let near = bar_window(today - chrono::Duration::days(1));
        assert!(far > near, "far={far} near={near}");
        // 上限 1200 根。
        assert!(bar_window(today - chrono::Duration::days(5000)) <= 1200);
    }

    #[test]
    fn the_day_of_the_week_is_read_from_the_date() {
        let sat = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        assert_eq!(sat.weekday(), Weekday::Sat);
        let mon = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(mon.weekday(), Weekday::Mon);
    }
}
