//! 市场总览装配 —— 大盘复盘与看板共用的聚合层。
//!
//! 数据来源是本地的 `daily_metrics` 宽表（由 `jobs::daily_metrics`
//! 在日线同步之后计算），指数行情走实时上游。
//!
//! 两条口径约定：
//!   - **停牌过滤**：`volume = 0 且 change_pct = 0` 的标的是真停牌，不计入涨跌家数；
//!     有涨跌幅浮点误差的标的保留，以对齐主流行情软件的口径。
//!   - **降级不是错误**：上游指数拉取失败时返回空指数列表并把
//!     `data_source` 置为 `"degraded"`，绝不把整页变成 5xx。

use chrono::{Datelike, NaiveDate};
use serde_json::json;
use sqlx::Row;

use crate::adapters::provider::Dataset;
use crate::error::{AppError, AppResult};
use crate::models::recap::{
    ActivityStats, BoardTier, Breadth, LimitStats, MarketOverview, OverviewIndex, SectorRankItem,
    SectorRankLeader, TrendStats,
};
use crate::services::emotion::{self, EmotionMetrics};
use crate::state::AppState;

/// 强涨 / 强跌阈值（百分比）。
const STRONG_PCT: f64 = 3.0;
/// 高换手阈值（百分比）。
const HIGH_TURNOVER_PCT: f64 = 5.0;
/// 高量比阈值。
const HIGH_VOL_RATIO: f64 = 1.5;
/// 板块榜单条数。
const SECTOR_LIMIT: usize = 5;

/// One row of the local metric wide table, joined with the static profile.
struct MetricRow {
    code: String,
    name: String,
    board: Option<String>,
    close: Option<f64>,
    change_pct: Option<f64>,
    amount: Option<f64>,
    turnover_pct: Option<f64>,
    volume: Option<i64>,
    ma5: Option<f64>,
    ma20: Option<f64>,
    ma60: Option<f64>,
    vol_ratio_5d: Option<f64>,
    high_60d: Option<f64>,
    low_60d: Option<f64>,
    limit_up: bool,
    limit_down: bool,
    broken_limit_up: bool,
    consecutive_limit_ups: i32,
}

/// Resolve the trading day to report on.
///
/// Falls back from `daily_metrics` to `daily_bars` so the recap
/// still works before the metric job has run for the first time.
pub async fn resolve_as_of(db: &sqlx::PgPool) -> AppResult<Option<NaiveDate>> {
    let from_metrics: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_metrics")
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("daily_metrics max date: {e}")))?;
    if from_metrics.is_some() {
        return Ok(from_metrics);
    }
    let from_bars: Option<NaiveDate> = sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_bars")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("daily_bars max date: {e}")))?;
    Ok(from_bars)
}

/// Load the metric rows of one trading day.
async fn load_rows(db: &sqlx::PgPool, as_of: NaiveDate) -> AppResult<Vec<MetricRow>> {
    let rows = sqlx::query(
        "SELECT m.code,
                COALESCE(p.name, '')          AS name,
                p.board                      AS board,
                m.close::float8              AS close,
                m.change_pct::float8         AS change_pct,
                m.amount::float8             AS amount,
                m.turnover_pct::float8       AS turnover_pct,
                m.volume                     AS volume,
                m.ma5::float8                AS ma5,
                m.ma20::float8               AS ma20,
                m.ma60::float8               AS ma60,
                m.vol_ratio_5d::float8       AS vol_ratio_5d,
                m.high_60d::float8           AS high_60d,
                m.low_60d::float8            AS low_60d,
                m.limit_up                   AS limit_up,
                m.limit_down                 AS limit_down,
                m.broken_limit_up            AS broken_limit_up,
                m.consecutive_limit_ups      AS consecutive_limit_ups
         FROM daily_metrics m
         LEFT JOIN instrument_profile p ON p.code = m.code
         WHERE m.trade_date = $1",
    )
    .bind(as_of)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load daily metrics: {e}")))?;

    Ok(rows
        .into_iter()
        .map(|r| MetricRow {
            code: r.get::<String, _>("code"),
            name: r.get::<String, _>("name"),
            board: r.get::<Option<String>, _>("board"),
            close: r.get::<Option<f64>, _>("close"),
            change_pct: r.get::<Option<f64>, _>("change_pct"),
            amount: r.get::<Option<f64>, _>("amount"),
            turnover_pct: r.get::<Option<f64>, _>("turnover_pct"),
            volume: r.get::<Option<i64>, _>("volume"),
            ma5: r.get::<Option<f64>, _>("ma5"),
            ma20: r.get::<Option<f64>, _>("ma20"),
            ma60: r.get::<Option<f64>, _>("ma60"),
            vol_ratio_5d: r.get::<Option<f64>, _>("vol_ratio_5d"),
            high_60d: r.get::<Option<f64>, _>("high_60d"),
            low_60d: r.get::<Option<f64>, _>("low_60d"),
            limit_up: r.get::<bool, _>("limit_up"),
            limit_down: r.get::<bool, _>("limit_down"),
            broken_limit_up: r.get::<bool, _>("broken_limit_up"),
            consecutive_limit_ups: r.get::<i32, _>("consecutive_limit_ups"),
        })
        .collect())
}

/// True when the row is a real suspension (no volume AND no move).
///
/// A stock whose change is a float-epsilon away from zero still traded —
/// it must stay in the breadth count.
fn is_suspended(row: &MetricRow) -> bool {
    let volume = row.volume.unwrap_or(0);
    let change = row.change_pct.unwrap_or(0.0);
    volume == 0 && change == 0.0
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

/// Assemble the whole-market aggregate.
///
/// `as_of` = `None` means "the latest day that has data".
/// Assemble the whole-market aggregate.
///
/// `as_of` = `None` means "the market day the live quotes belong to".
///
/// The local `daily_metrics` wide table is refreshed by the daily sync
/// job, so it can lag behind the live market by a session or two. The
/// recap must always describe the **market day**: when the table is
/// behind, the breadth is rebuilt from the live upstream snapshot
/// instead of reporting another session's numbers under today's date.
pub async fn build_market_overview(
    state: &AppState,
    as_of: Option<NaiveDate>,
) -> AppResult<MarketOverview> {
    let mut overview = MarketOverview {
        data_source: "tickflow".to_string(),
        ..Default::default()
    };

    // The upstream may be degraded — flag it, but keep serving the cached
    // numbers rather than failing the whole request.
    if state.market_health.current() == crate::adapters::tickflow::MarketHealth::Degraded {
        overview.data_source = "degraded".to_string();
    }

    // --- indices (live upstream; failure degrades, never 5xx) -----------
    let mut market_day = None;
    let index_source = state.data_sources.resolve(Dataset::Indices).await;
    let indices_result = match index_source {
        Some(s) => s.indices().await,
        None => Err(AppError::DataSourceUnsupported(
            "没有数据源能提供指数行情能力".into(),
        )),
    };
    match indices_result {
        Ok(indices) => {
            market_day = market_day_of(&indices);
            overview.indices = indices
                .into_iter()
                .map(|i| OverviewIndex {
                    code: i.code,
                    name: i.name,
                    price: Some(i.price),
                    change_pct: Some(i.change_pct),
                })
                .collect();
        }
        Err(e) => {
            tracing::warn!("market overview: index fetch failed: {e}");
            overview.data_source = "degraded".to_string();
        }
    }

    // The wide table's own day — reported so the UI can say how far
    // behind the local store is.
    let local_day = resolve_as_of(&state.db).await?;

    // The day the recap is about.
    let (day, use_table) = match as_of {
        // An explicit day is a historical recap — read it from the table.
        Some(d) => (Some(d), true),
        None => match (market_day, local_day) {
            // The table is behind the live market → describe the market
            // day and take the breadth from the live snapshot.
            (Some(m), Some(l)) if m > l => (Some(m), false),
            (_, Some(l)) => (Some(l), true),
            (Some(m), None) => (Some(m), false),
            _ => (None, false),
        },
    };
    overview.as_of = day;
    overview.local_date = local_day;

    let Some(as_of) = day else {
        return Ok(overview);
    };

    let (leading, _lagging, total) = if use_table {
        let rows = load_rows(&state.db, as_of).await?;
        compute_from_rows(&mut overview, &rows)
    } else {
        // The table describes another session — the live snapshot is the
        // only honest source for today's breadth.
        fill_live_market(state, &mut overview).await
    };

    // --- emotion score --------------------------------------------------
    let index_changes: Vec<f64> = overview
        .indices
        .iter()
        .filter_map(|i| i.change_pct)
        .collect();
    let tier2_count: u32 = overview
        .limit
        .tiers
        .iter()
        .filter(|t| t.boards >= 2)
        .map(|t| t.count)
        .sum();
    let mainline_avg = leading
        .iter()
        .map(|s| s.avg_pct)
        .fold(None, |acc: Option<f64>, v| {
            Some(acc.map_or(v, |a| a.max(v)))
        });
    let mainline_cover = leading
        .iter()
        .map(|s| ratio(s.count, total))
        .fold(None, |acc: Option<f64>, v| {
            Some(acc.map_or(v, |a| a.max(v)))
        });

    let metrics = EmotionMetrics {
        avg_index_pct: (!index_changes.is_empty()).then(|| mean(&index_changes)),
        up_pct: Some(overview.breadth.up_pct),
        avg_pct: Some(overview.breadth.avg_pct),
        median_pct: Some(overview.breadth.median_pct),
        strong_diff_pct: Some(
            (overview.breadth.strong_up as f64 - overview.breadth.strong_down as f64)
                / total.max(1) as f64
                * 100.0,
        ),
        avg_vol_ratio: Some(overview.activity.vol_ratio),
        high_vol_pct: Some(overview.activity.high_vol_ratio),
        limit_up: Some(overview.limit.limit_up as f64),
        seal_rate: Some(overview.limit.seal_rate),
        max_boards: Some(overview.limit.max_boards as f64),
        tier2_count: Some(tier2_count as f64),
        down_pct: Some(overview.breadth.down_pct),
        strong_down_pct: Some((overview.breadth.strong_down as f64 / total.max(1) as f64) * 100.0),
        mainline_avg,
        mainline_cover_pct: mainline_cover,
    };
    // The emotion configuration is a market-wide口径 for now — the
    // per-user override lands with the settings panel.
    overview.emotion = emotion::compute(&metrics, None);
    overview.industry_rank = leading;

    Ok(overview)
}

/// The trading day the live index quotes belong to.
///
/// The upstream stamps the index quote with its last trade time, so the
/// CST date of the newest quote is the market day. A weekend stamp is
/// rolled back to Friday — the market does not trade on Saturday.
fn market_day_of(indices: &[crate::models::market::IndexQuote]) -> Option<NaiveDate> {
    let newest = indices.iter().map(|i| i.timestamp).max()?;
    let day = newest
        .with_timezone(&crate::models::market::CST)
        .date_naive();
    Some(match day.weekday() {
        chrono::Weekday::Sat => day - chrono::Duration::days(1),
        chrono::Weekday::Sun => day - chrono::Duration::days(2),
        _ => day,
    })
}

/// Compute the aggregate from the local wide table.
///
/// Returns the leading / lagging board ranking and the traded count.
fn compute_from_rows(
    overview: &mut MarketOverview,
    rows: &[MetricRow],
) -> (Vec<SectorRankItem>, Vec<SectorRankItem>, u32) {
    let traded: Vec<&MetricRow> = rows.iter().filter(|r| !is_suspended(r)).collect();

    // --- breadth --------------------------------------------------------
    let changes: Vec<f64> = traded.iter().filter_map(|r| r.change_pct).collect();
    let total = traded.len() as u32;
    let up = changes.iter().filter(|c| **c > 0.0).count() as u32;
    let down = changes.iter().filter(|c| **c < 0.0).count() as u32;
    let flat = total.saturating_sub(up + down);
    let strong_up = changes.iter().filter(|c| **c >= STRONG_PCT).count() as u32;
    let strong_down = changes.iter().filter(|c| **c <= -STRONG_PCT).count() as u32;

    overview.breadth = Breadth {
        total,
        up,
        down,
        flat,
        up_pct: ratio(up, total),
        down_pct: ratio(down, total),
        avg_pct: mean(&changes),
        median_pct: median(&changes),
        strong_up,
        strong_down,
    };
    overview.total_amount = traded.iter().map(|r| r.amount.unwrap_or(0.0)).sum();

    // --- limit-up structure + consecutive ladder -----------------------
    let limit_up = traded.iter().filter(|r| r.limit_up).count() as u32;
    let broken = traded.iter().filter(|r| r.broken_limit_up).count() as u32;
    let limit_down = traded.iter().filter(|r| r.limit_down).count() as u32;
    let max_boards = traded
        .iter()
        .map(|r| r.consecutive_limit_ups.max(0) as u32)
        .max()
        .unwrap_or(0);

    let mut tier_counts: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    for r in &traded {
        let n = r.consecutive_limit_ups.max(0) as u32;
        if n > 0 {
            *tier_counts.entry(n).or_insert(0) += 1;
        }
    }
    let mut tiers: Vec<BoardTier> = tier_counts
        .into_iter()
        .map(|(boards, count)| BoardTier { boards, count })
        .collect();
    // Highest board first — the ladder reads top-down.
    tiers.sort_by_key(|t| std::cmp::Reverse(t.boards));

    overview.limit = LimitStats {
        limit_up,
        broken,
        limit_down,
        max_boards,
        seal_rate: if limit_up + broken > 0 {
            limit_up as f64 / (limit_up + broken) as f64 * 100.0
        } else {
            0.0
        },
        tiers,
    };

    // --- moving-average positioning ------------------------------------
    let above = |ma: fn(&MetricRow) -> Option<f64>| -> u32 {
        traded
            .iter()
            .filter(|r| match (r.close, ma(r)) {
                (Some(c), Some(m)) => c >= m,
                _ => false,
            })
            .count() as u32
    };
    let above_ma5 = above(|r| r.ma5);
    let above_ma20 = above(|r| r.ma20);
    let above_ma60 = above(|r| r.ma60);
    let new_high = traded
        .iter()
        .filter(|r| match (r.close, r.high_60d) {
            (Some(c), Some(h)) => c >= h,
            _ => false,
        })
        .count() as u32;
    let new_low = traded
        .iter()
        .filter(|r| match (r.close, r.low_60d) {
            (Some(c), Some(l)) => c <= l,
            _ => false,
        })
        .count() as u32;
    overview.trend = TrendStats {
        above_ma5,
        above_ma20,
        above_ma60,
        above_ma5_pct: ratio(above_ma5, total),
        above_ma20_pct: ratio(above_ma20, total),
        above_ma60_pct: ratio(above_ma60, total),
        new_high,
        new_low,
    };

    // --- turnover / volume ratio ---------------------------------------
    let turnovers: Vec<f64> = traded.iter().filter_map(|r| r.turnover_pct).collect();
    let vol_ratios: Vec<f64> = traded.iter().filter_map(|r| r.vol_ratio_5d).collect();
    let high_turnover = turnovers
        .iter()
        .filter(|t| **t >= HIGH_TURNOVER_PCT)
        .count() as u32;
    let high_vol_ratio_count = vol_ratios.iter().filter(|v| **v >= HIGH_VOL_RATIO).count();
    overview.activity = ActivityStats {
        avg_turnover: mean(&turnovers),
        high_turnover,
        high_vol_ratio: ratio(high_vol_ratio_count as u32, total),
        vol_ratio: if vol_ratios.is_empty() {
            1.0
        } else {
            mean(&vol_ratios)
        },
    };

    // --- industry ranking ---------------------------------------------
    let (leading, lagging) = rank_industries(&traded, total);
    overview.industry_lagging = lagging.clone();

    (leading, lagging, total)
}

/// Rebuild the breadth block from the live upstream snapshot.
///
/// The upstream publishes the whole market in one call, so the breadth,
/// the limit-up counts, the traded value and the board ranking can all be
/// taken from the live quotes — no local history needed.
async fn fill_live_market(
    state: &AppState,
    overview: &mut MarketOverview,
) -> (Vec<SectorRankItem>, Vec<SectorRankItem>, u32) {
    let universe_source = state.data_sources.resolve(Dataset::Realtime).await;
    let quotes = match match universe_source {
        Some(s) => s.universe_quotes().await,
        None => Err(AppError::DataSourceUnsupported(
            "没有数据源能提供实时行情能力".into(),
        )),
    } {
        Ok(q) if !q.is_empty() => q,
        Ok(_) => {
            tracing::warn!("market overview: the live universe is empty");
            overview.data_source = "degraded".to_string();
            return (Vec::new(), Vec::new(), 0);
        }
        Err(e) => {
            tracing::warn!("market overview: live universe fetch failed: {e}");
            overview.data_source = "degraded".to_string();
            return (Vec::new(), Vec::new(), 0);
        }
    };

    // The industry board of every instrument — the local profile carries
    // the 申万 classification.
    let boards = load_board_map(&state.db).await.unwrap_or_default();

    let mut changes: Vec<f64> = Vec::with_capacity(quotes.len());
    let mut total_amount = 0.0f64;
    let mut limit_up = 0u32;
    let mut limit_down = 0u32;
    let mut up = 0u32;
    let mut down = 0u32;
    let mut flat = 0u32;
    let mut strong_up = 0u32;
    let mut strong_down = 0u32;
    let mut groups: std::collections::HashMap<String, LiveBoard> = std::collections::HashMap::new();

    for quote in &quotes {
        // A suspended stock has no volume and no move — it is not part of
        // the market's breadth.
        if quote.volume == 0 && quote.change_pct == 0.0 {
            continue;
        }
        let pct = quote.change_pct;
        changes.push(pct);
        total_amount += quote.amount;
        if pct > 0.05 {
            up += 1;
        } else if pct < -0.05 {
            down += 1;
        } else {
            flat += 1;
        }
        if pct >= STRONG_PCT {
            strong_up += 1;
        }
        if pct <= -STRONG_PCT {
            strong_down += 1;
        }
        let bare = crate::models::codes::normalize(&quote.code)
            .map(|c| c.bare)
            .unwrap_or_else(|| quote.code.clone());
        let limit = crate::models::codes::limit_pct(&bare);
        if pct >= limit - 0.3 {
            limit_up += 1;
        } else if pct <= -limit + 0.3 {
            limit_down += 1;
        }
        if let Some(board) = boards.get(&bare) {
            let entry = groups.entry(board.clone()).or_insert(LiveBoard {
                count: 0,
                sum: 0.0,
                up: 0,
                down: 0,
                leader: None,
            });
            entry.count += 1;
            entry.sum += pct;
            if pct > 0.05 {
                entry.up += 1;
            } else if pct < -0.05 {
                entry.down += 1;
            }
            if entry
                .leader
                .as_ref()
                .map(|l| l.change_pct < pct)
                .unwrap_or(true)
            {
                entry.leader = Some(SectorRankLeader {
                    code: quote.code.clone(),
                    name: quote.name.clone(),
                    change_pct: pct,
                });
            }
        }
    }

    let total = up + down + flat;
    overview.breadth = Breadth {
        total,
        up,
        down,
        flat,
        up_pct: ratio(up, total),
        down_pct: ratio(down, total),
        avg_pct: mean(&changes),
        median_pct: median(&changes),
        strong_up,
        strong_down,
    };
    overview.total_amount = total_amount;
    overview.limit = LimitStats {
        limit_up,
        broken: 0,
        limit_down,
        max_boards: 0,
        seal_rate: 0.0,
        tiers: Vec::new(),
    };
    // The volume ratio needs five sessions of history — the live snapshot
    // has none. The neutral 1.0 matches the local fallback, and the data
    // note tells the model that this口径 is missing today.
    overview.activity = ActivityStats {
        vol_ratio: 1.0,
        ..ActivityStats::default()
    };

    let (leading, lagging) = rank_live_boards(groups);
    overview.industry_lagging = lagging.clone();

    (leading, lagging, total)
}

/// The live board accumulator.
struct LiveBoard {
    count: u32,
    sum: f64,
    up: u32,
    down: u32,
    leader: Option<SectorRankLeader>,
}

/// Turn the live board buckets into the leading / lagging ranking.
fn rank_live_boards(
    groups: std::collections::HashMap<String, LiveBoard>,
) -> (Vec<SectorRankItem>, Vec<SectorRankItem>) {
    let mut items: Vec<SectorRankItem> = groups
        .into_iter()
        .map(|(name, g)| SectorRankItem {
            name,
            count: g.count,
            avg_pct: if g.count > 0 {
                g.sum / g.count as f64
            } else {
                0.0
            },
            up_count: g.up,
            down_count: g.down,
            leader: g.leader,
        })
        .collect();
    if items.is_empty() {
        return (Vec::new(), Vec::new());
    }
    items.sort_by(|a, b| {
        b.avg_pct
            .partial_cmp(&a.avg_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let leading: Vec<SectorRankItem> = items.iter().take(SECTOR_LIMIT).cloned().collect();
    let mut lagging: Vec<SectorRankItem> = items.iter().rev().take(SECTOR_LIMIT).cloned().collect();
    lagging.sort_by(|a, b| {
        a.avg_pct
            .partial_cmp(&b.avg_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    (leading, lagging)
}

/// The 申万 board of every instrument — bare code to board name.
async fn load_board_map(db: &sqlx::PgPool) -> AppResult<std::collections::HashMap<String, String>> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT code, board FROM instrument_profile WHERE board IS NOT NULL AND board <> ''",
    )
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load board map: {e}")))?;
    Ok(rows
        .into_iter()
        .filter_map(|(code, board)| board.map(|b| (code, b)))
        .collect())
}

fn ratio(part: u32, whole: u32) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64 * 100.0
    }
}

/// Group the traded rows by board and split them into leading / lagging.
fn rank_industries(rows: &[&MetricRow], total: u32) -> (Vec<SectorRankItem>, Vec<SectorRankItem>) {
    use std::collections::HashMap;

    struct Acc {
        count: u32,
        sum: f64,
        up: u32,
        down: u32,
        leader: Option<SectorRankLeader>,
    }

    let mut groups: HashMap<String, Acc> = HashMap::new();
    for row in rows {
        let Some(board) = row.board.clone().filter(|b| !b.is_empty()) else {
            continue;
        };
        let change = row.change_pct.unwrap_or(0.0);
        let entry = groups.entry(board).or_insert(Acc {
            count: 0,
            sum: 0.0,
            up: 0,
            down: 0,
            leader: None,
        });
        entry.count += 1;
        entry.sum += change;
        if change > 0.0 {
            entry.up += 1;
        } else if change < 0.0 {
            entry.down += 1;
        }
        // 0.00% is a valid change — a flat stock IS the leader when the
        // whole board is down. Only a missing quote sorts last.
        let better = match &entry.leader {
            None => row.change_pct.is_some(),
            Some(l) => match row.change_pct {
                Some(c) => c > l.change_pct,
                None => false,
            },
        };
        if better {
            entry.leader = Some(SectorRankLeader {
                code: row.code.clone(),
                name: row.name.clone(),
                change_pct: change,
            });
        }
    }

    let mut items: Vec<SectorRankItem> = groups
        .into_iter()
        .map(|(name, acc)| SectorRankItem {
            name,
            count: acc.count,
            avg_pct: if acc.count > 0 {
                acc.sum / acc.count as f64
            } else {
                0.0
            },
            up_count: acc.up,
            down_count: acc.down,
            leader: acc.leader,
        })
        .collect();
    // Boards with a single member are not a "board" in any useful sense.
    items.retain(|i| i.count >= 2);
    items.sort_by(|a, b| {
        b.avg_pct
            .partial_cmp(&a.avg_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let leading: Vec<SectorRankItem> = items.iter().take(SECTOR_LIMIT).cloned().collect();
    let mut lagging: Vec<SectorRankItem> = items.iter().rev().take(SECTOR_LIMIT).cloned().collect();
    lagging.sort_by(|a, b| {
        a.avg_pct
            .partial_cmp(&b.avg_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let _ = total;
    (leading, lagging)
}

/// One-line summary shown in the history list and the SSE `meta` event.
pub fn recap_summary(overview: &MarketOverview) -> String {
    let idx = overview
        .indices
        .iter()
        .take(4)
        .map(|i| {
            format!(
                "{} {:+.2}%",
                short_index_name(&i.name),
                i.change_pct.unwrap_or(0.0)
            )
        })
        .collect::<Vec<_>>()
        .join("、");
    let idx = if idx.is_empty() {
        "指数缺失".to_string()
    } else {
        idx
    };
    format!(
        "{} | 情绪{}({}) | 涨停{} | 成交{:.0}亿",
        idx,
        overview.emotion.score,
        overview.emotion.label,
        overview.limit.limit_up,
        overview.total_amount / 1e8
    )
}

/// Short index names — the full names do not fit in a history list row.
fn short_index_name(name: &str) -> &str {
    match name {
        "上证指数" => "上",
        "深证成指" => "深",
        "创业板指" => "创",
        "科创综指" | "科创50" => "科",
        other => other,
    }
}

/// The JSON payload of the `recap.meta` SSE event.
pub fn recap_meta(overview: &MarketOverview) -> serde_json::Value {
    json!({
        "as_of": overview.as_of.map(|d| d.to_string()),
        "emotion_score": overview.emotion.score,
        "emotion_label": overview.emotion.label,
        "summary": recap_summary(overview),
        "data_source": overview.data_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: &str, change: f64, volume: i64) -> MetricRow {
        MetricRow {
            code: code.into(),
            name: code.into(),
            board: Some("银行".into()),
            close: Some(10.0),
            change_pct: Some(change),
            amount: Some(1e8),
            turnover_pct: Some(1.0),
            volume: Some(volume),
            ma5: Some(9.0),
            ma20: Some(9.5),
            ma60: Some(9.8),
            vol_ratio_5d: Some(1.1),
            high_60d: Some(12.0),
            low_60d: Some(8.0),
            limit_up: false,
            limit_down: false,
            broken_limit_up: false,
            consecutive_limit_ups: 0,
        }
    }

    fn index_quote(at: &str) -> crate::models::market::IndexQuote {
        use chrono::TimeZone;
        crate::models::market::IndexQuote {
            code: "SH000001".into(),
            name: "上证指数".into(),
            price: 3600.0,
            change: 10.0,
            change_pct: 0.28,
            timestamp: crate::models::market::CST
                .with_ymd_and_hms(
                    at[..4].parse().unwrap(),
                    at[5..7].parse().unwrap(),
                    at[8..10].parse().unwrap(),
                    15,
                    0,
                    0,
                )
                .unwrap(),
        }
    }

    #[test]
    fn market_day_follows_the_live_index_quotes() {
        // A regular session — the quote's own day.
        let quotes = vec![index_quote("2026-12-01")];
        assert_eq!(
            market_day_of(&quotes),
            Some(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap())
        );
    }

    #[test]
    fn market_day_rolls_the_weekend_back_to_friday() {
        // Saturday -> Friday, Sunday -> Friday.
        let saturday = vec![index_quote("2026-11-28")];
        assert_eq!(
            market_day_of(&saturday),
            Some(NaiveDate::from_ymd_opt(2026, 11, 27).unwrap())
        );
        let sunday = vec![index_quote("2026-11-29")];
        assert_eq!(
            market_day_of(&sunday),
            Some(NaiveDate::from_ymd_opt(2026, 11, 27).unwrap())
        );
    }

    #[test]
    fn suspended_rows_are_excluded_from_the_breadth() {
        let flat_suspended = row("000001", 0.0, 0);
        assert!(is_suspended(&flat_suspended));
        let epsilon = row("000002", 0.0000001, 0);
        assert!(!is_suspended(&epsilon));
        let normal = row("000003", 1.0, 100);
        assert!(!is_suspended(&normal));
    }

    #[test]
    fn median_and_mean_handle_empty_input() {
        assert_eq!(mean(&[]), 0.0);
        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[1.0, 2.0, 3.0]), 2.0);
        assert!((mean(&[1.0, 3.0]) - 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn industry_ranking_splits_leading_and_lagging() {
        let a = row("000001", 3.0, 10);
        let b = row("000002", 2.0, 10);
        let mut c = row("000003", -2.0, 10);
        c.board = Some("钢铁".into());
        let mut d = row("000004", -3.0, 10);
        d.board = Some("钢铁".into());
        let rows: Vec<&MetricRow> = vec![&a, &b, &c, &d];
        let (leading, lagging) = rank_industries(&rows, 3);
        assert!(!leading.is_empty());
        assert_eq!(leading[0].name, "银行");
        assert_eq!(leading[0].avg_pct, 2.5);
        assert_eq!(lagging[0].name, "钢铁");
        assert_eq!(lagging[0].avg_pct, -2.5);
    }

    #[test]
    fn summary_uses_short_index_names() {
        let overview = MarketOverview {
            as_of: NaiveDate::from_ymd_opt(2026, 11, 25),
            total_amount: 1.2e12,
            emotion: crate::models::recap::EmotionScore {
                score: 58,
                label: "偏暖".into(),
                radar: vec![],
            },
            limit: LimitStats {
                limit_up: 40,
                ..Default::default()
            },
            indices: vec![OverviewIndex {
                code: "SH000001".into(),
                name: "上证指数".into(),
                price: Some(3000.0),
                change_pct: Some(1.25),
            }],
            ..Default::default()
        };
        let summary = recap_summary(&overview);
        assert!(summary.contains("上 +1.25%"));
        assert!(summary.contains("情绪58(偏暖)"));
        assert!(summary.contains("涨停40"));
    }
}
