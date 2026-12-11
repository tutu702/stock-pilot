//! Key price level computation.
//!
//! Pure functions over a daily bar series — no IO, no state. The caller
//! supplies the bars and (optionally) the daily turnover rate, which the
//! chip distribution model uses to decay old cost positions.
//!
//! Eleven level groups are produced, each one a switch in the frontend:
//!
//! | key | group | meaning |
//! |---|---|---|
//! | `sr` | 成交密集区 | chip distribution — where the cost basis sits |
//! | `pivot` | 枢轴点 | classic P / R1-R3 / S1-S3 |
//! | `extreme` | 前高前低 | 60 / 250-day extremes + recent swings |
//! | `boll` | 布林带 | MA20 ± 2σ |
//! | `keltner_s` / `keltner_m` / `keltner_l` | Keltner 通道 | MA20/60/120 ± n×ATR |
//! | `atr_stop` | ATR 通道 | close ± n×ATR |
//! | `gap` | 缺口位 | unfilled gaps |
//! | `fib` | 斐波那契 | retracement levels of the recent swing |
//! | `round` | 整数关口 | psychological round numbers |

use std::collections::BTreeMap;
use std::sync::Arc;

use redis::AsyncCommands;

use crate::error::AppResult;
use crate::models::codes::Code;
use crate::models::levels::{AtrSeries, BandSeries, LevelSeries, LevelsResponse, PriceLevel};
use crate::models::market::KlineBar;
use crate::services::data_source::DataSourceResolver;
use crate::services::indicators::sma;
use crate::services::kline::{CacheMetrics, KlineService};
use crate::services::stocks::float_shares;

/// The level group keys, in the order the frontend renders them.
pub const LEVEL_TYPES: [&str; 11] = [
    "sr",
    "pivot",
    "extreme",
    "boll",
    "keltner_s",
    "keltner_m",
    "keltner_l",
    "atr_stop",
    "gap",
    "fib",
    "round",
];

/// Default number of trading days the analysis window covers.
pub const DEFAULT_DAYS: u32 = 250;

/// Bounds of the `days` query parameter.
pub const MIN_DAYS: u32 = 30;
pub const MAX_DAYS: u32 = 500;

/// How long a computed level set stays valid.
const LEVELS_TTL_SECONDS: u64 = 600;

/// Number of price buckets the chip distribution is binned into.
const CHIP_BINS: usize = 40;

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/// Key price level service — fetches the daily bars, computes the levels
/// and caches the result in Redis.
pub struct LevelsService<'a> {
    pub resolver: &'a DataSourceResolver,
    pub metrics: Arc<CacheMetrics>,
    /// The startup-loaded stock profiles — a code that isn't a known
    /// instrument has no levels to report.
    pub profiles: &'a Arc<dashmap::DashMap<String, crate::services::stocks::StockProfile>>,
    /// 本地库 —— 内存维表没命中时回查(`instrument_profile` / `stock_basic`)。
    pub db: &'a sqlx::PgPool,
}

impl<'a> LevelsService<'a> {
    /// Compute the level set for one stock.
    ///
    /// `turnovers` — when present, the daily turnover rate in percent; the
    /// chip distribution decays the accumulated chips by it. Absent, the
    /// chips accumulate without decay (plain volume profile).
    pub async fn compute(
        &self,
        code: &Code,
        days: u32,
        from: Option<&str>,
        to: Option<&str>,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<LevelsResponse> {
        let days = days.clamp(MIN_DAYS, MAX_DAYS) as usize;
        let mut redis = redis;

        // 1. Redis cache — the level set only changes when a new daily bar
        //    appears, so it can live much longer than the quote cache.
        let cache_key = levels_cache_key(&code.symbol, days as u32, from, to);
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(resp) = serde_json::from_str::<LevelsResponse>(&json) {
                    return Ok(resp);
                }
            }
        }

        // 2. The stock has to exist — an unknown code is a 404, not an
        //    empty level set.
        crate::services::stocks::profile_with_fallback(self.profiles, self.db, code).await?;

        // 3. Daily bars — the kline service caches them in Redis for an hour.
        let kline = KlineService {
            resolver: self.resolver,
            metrics: self.metrics.clone(),
        };
        // A date range wins over the day count — the caller picked the
        // window explicitly, so the full history of that window is used.
        let window = if from.is_some() || to.is_some() {
            MAX_DAYS as usize
        } else {
            days
        };
        let kline = kline
            .compute(
                code,
                crate::services::kline::PERIOD_DAY,
                None,
                None,
                None,
                redis.as_deref_mut(),
            )
            .await?;
        let bars: Vec<KlineBar> = kline.bars.into_iter().rev().take(window).rev().collect();
        let bars = filter_by_date(bars, from, to);
        if bars.is_empty() {
            return Ok(empty_response(&code.bare));
        }

        // 4. Turnover rate per bar — needs the free-float share count.
        //    The upstream reports the daily volume in 手 (lots of 100
        //    shares), so the share count has to be scaled before the
        //    turnover percentage is computed.
        let shares = float_shares(self.resolver, &code.symbol, redis.as_deref_mut()).await;
        let turnovers: Option<Vec<f64>> = shares.filter(|s| *s > 0.0).map(|shares| {
            bars.iter()
                .map(|b| b.volume as f64 * 100.0 / shares * 100.0)
                .collect()
        });

        // 5. Compute.
        let levels = compute_levels(&bars, turnovers.as_deref());
        let series = build_series(&bars);
        let close = bars.last().map(|b| b.close);
        let dates = bars.iter().map(|b| b.ts.clone()).collect();
        let resp = LevelsResponse {
            code: code.bare.clone(),
            close,
            dates,
            levels,
            series,
        };

        // 6. Cache the payload.
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> =
                    conn.set_ex(&cache_key, payload, LEVELS_TTL_SECONDS).await;
            }
        }
        Ok(resp)
    }
}

fn levels_cache_key(symbol: &str, days: u32, from: Option<&str>, to: Option<&str>) -> String {
    format!(
        "market:levels:{symbol}:{days}:{}:{}",
        from.unwrap_or("-"),
        to.unwrap_or("-")
    )
}

/// Keep the bars inside the `YYYY-MM-DD` range. ISO dates compare
/// lexicographically, so a plain string comparison is enough.
fn filter_by_date(bars: Vec<KlineBar>, from: Option<&str>, to: Option<&str>) -> Vec<KlineBar> {
    bars.into_iter()
        .filter(|b| from.map(|f| b.ts.as_str() >= f).unwrap_or(true))
        .filter(|b| to.map(|t| b.ts.as_str() <= t).unwrap_or(true))
        .collect()
}

fn empty_response(code: &str) -> LevelsResponse {
    LevelsResponse {
        code: code.to_string(),
        close: None,
        dates: vec![],
        levels: LEVEL_TYPES
            .iter()
            .map(|k| (k.to_string(), vec![]))
            .collect(),
        series: LevelSeries::default(),
    }
}

// ---------------------------------------------------------------------------
// Level computation
// ---------------------------------------------------------------------------

/// Compute all eleven level groups.
pub fn compute_levels(
    bars: &[KlineBar],
    turnovers: Option<&[f64]>,
) -> BTreeMap<String, Vec<PriceLevel>> {
    let mut out: BTreeMap<String, Vec<PriceLevel>> = LEVEL_TYPES
        .iter()
        .map(|k| (k.to_string(), vec![]))
        .collect();
    if bars.is_empty() {
        return out;
    }
    out.insert("sr".into(), support_resistance(bars, turnovers, CHIP_BINS));
    out.insert("pivot".into(), pivot_points(bars));
    out.insert("extreme".into(), extreme_levels(bars));
    out.insert("boll".into(), boll_channel(bars));
    out.insert(
        "keltner_s".into(),
        keltner_band(bars, 20, 2.0, "短期", "keltner_s"),
    );
    out.insert(
        "keltner_m".into(),
        keltner_band(bars, 60, 2.5, "中期", "keltner_m"),
    );
    out.insert(
        "keltner_l".into(),
        keltner_band(bars, 120, 3.0, "长期", "keltner_l"),
    );
    out.insert("atr_stop".into(), atr_stops(bars));
    out.insert("gap".into(), gap_levels(bars, 120));
    out.insert("fib".into(), fibonacci_levels(bars, 120));
    out.insert("round".into(), round_numbers(bars, 0.10, 8));
    out
}

/// One-line summary of the level set — the pressure/support headline.
///
/// It goes into the AI prompt *and* into the SSE `analysis.meta` frame, so
/// the UI can show the same numbers the report quotes. Only the two
/// nearest levels on each side are listed: a longer list buries the point
/// and the report is expected to be scannable.
pub fn summarize_levels(levels: &BTreeMap<String, Vec<PriceLevel>>, close: Option<f64>) -> String {
    let Some(close) = close else {
        return "无收盘价，价位不可用".to_string();
    };

    // `sr` (成交密集区) and `pivot` (枢轴点) are the two groups that carry
    // a directional meaning; the bands (boll / keltner / atr) move with the
    // price and would only confuse the headline.
    const HEADLINE_GROUPS: [&str; 3] = ["sr", "pivot", "extreme"];

    let mut resistances: Vec<&PriceLevel> = Vec::new();
    let mut supports: Vec<&PriceLevel> = Vec::new();
    for group in HEADLINE_GROUPS {
        let Some(items) = levels.get(group) else {
            continue;
        };
        for lv in items {
            if lv.value > close {
                resistances.push(lv);
            } else if lv.value < close {
                supports.push(lv);
            }
        }
    }

    // Nearest first.
    resistances.sort_by(|a, b| {
        a.value
            .partial_cmp(&b.value)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    supports.sort_by(|a, b| {
        b.value
            .partial_cmp(&a.value)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let fmt = |items: &[&PriceLevel]| -> String {
        items
            .iter()
            .take(2)
            .map(|lv| format!("{} {:.2}", lv.label, lv.value))
            .collect::<Vec<_>>()
            .join(" / ")
    };

    let res = fmt(&resistances);
    let sup = fmt(&supports);
    match (res.is_empty(), sup.is_empty()) {
        (true, true) => format!("现价 {close:.2}，附近无明确压力/支撑位"),
        (false, true) => format!("现价 {close:.2}，上方压力 {res}"),
        (true, false) => format!("现价 {close:.2}，下方支撑 {sup}"),
        (false, false) => format!("现价 {close:.2}，上方压力 {res}，下方支撑 {sup}"),
    }
}

/// Build the band curves (Bollinger / Keltner / ATR) sampled per day.
pub fn build_series(bars: &[KlineBar]) -> LevelSeries {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let ma20 = sma(&closes, 20);
    let ma60 = sma(&closes, 60);
    let ma120 = sma(&closes, 120);
    let sd20 = rolling_std(&closes, 20);
    let atr = atr14(bars);

    let boll = BandSeries {
        upper: zip_add(&ma20, &sd20, 2.0),
        lower: zip_add(&ma20, &sd20, -2.0),
        mid: Some(ma20.clone()),
    };
    let keltner_s = channel(&ma20, &atr, 2.0);
    let keltner_m = channel(&ma60, &atr, 2.5);
    let keltner_l = channel(&ma120, &atr, 3.0);
    let atr_series = AtrSeries {
        stop_loss: zip_add_f64(&closes, &atr, -2.0),
        take_profit: zip_add_f64(&closes, &atr, 2.0),
    };
    LevelSeries {
        boll: Some(boll),
        keltner_s: Some(keltner_s),
        keltner_m: Some(keltner_m),
        keltner_l: Some(keltner_l),
        atr: Some(atr_series),
    }
}

// ---------------------------------------------------------------------------
// 1. 成交密集区 — chip distribution
// ---------------------------------------------------------------------------

/// Chip distribution (换手率衰减模型) — the A-share "筹码分布" model.
///
/// Each trading day the chips of every price bucket are decayed by the
/// day's turnover rate (the share of holders that changed hands) and the
/// day's volume is spread across the buckets the candle covers. The result
/// is where the remaining cost basis sits.
///
/// Without a turnover rate the chips accumulate without decay, which turns
/// the model into a plain volume profile.
fn support_resistance(
    bars: &[KlineBar],
    turnovers: Option<&[f64]>,
    bins: usize,
) -> Vec<PriceLevel> {
    if bars.len() < 20 {
        return vec![];
    }
    let hi = bars.iter().map(|b| b.high).fold(f64::MIN, f64::max);
    let lo = bars.iter().map(|b| b.low).fold(f64::MAX, f64::min);
    if !(hi > lo && lo > 0.0) {
        return vec![];
    }
    let step = (hi - lo) / bins as f64;

    let mut chips = vec![0.0f64; bins];
    for (i, bar) in bars.iter().enumerate() {
        let turnover = turnovers.and_then(|t| t.get(i).copied()).unwrap_or(0.0);
        let decay_ratio = 1.0 - turnover.clamp(0.0, 100.0) / 100.0;
        if decay_ratio < 1.0 {
            for chip in chips.iter_mut() {
                *chip *= decay_ratio;
            }
        }
        let volume = bar.volume as f64;
        if volume <= 0.0 {
            continue;
        }
        let mut k_low = ((bar.low - lo) / step) as i64;
        let mut k_high = ((bar.high - lo) / step) as i64;
        if k_low > k_high {
            std::mem::swap(&mut k_low, &mut k_high);
        }
        k_low = k_low.clamp(0, bins as i64 - 1);
        k_high = k_high.clamp(0, bins as i64 - 1);
        let share = volume / (k_high - k_low + 1) as f64;
        for k in k_low..=k_high {
            chips[k as usize] += share;
        }
    }

    let bin_ids: Vec<usize> = (0..bins).filter(|k| chips[*k] > 0.0).collect();
    if bin_ids.is_empty() {
        return vec![];
    }
    let values: Vec<f64> = bin_ids.iter().map(|k| chips[*k]).collect();
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let close = bars[bars.len() - 1].close;
    let bin_mid = |k: usize| lo + (k as f64 + 0.5) * step;

    let mut out = vec![];
    // POC — the bucket holding the most chips (the biggest cost cluster).
    let mut poc_pos = 0usize;
    for i in 1..values.len() {
        if values[i] > values[poc_pos] {
            poc_pos = i;
        }
    }
    let poc = bin_mid(bin_ids[poc_pos]);
    out.push(level(
        poc,
        "成交密集区(POC)",
        "sr",
        side_of(poc, close),
        Some("strong"),
        None,
    ));

    // The two other clusters above the mean.
    let mut candidates: Vec<(usize, f64)> = values
        .iter()
        .enumerate()
        .filter(|(i, v)| **v > mean && *i != poc_pos)
        .map(|(i, v)| (i, *v))
        .collect();
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (i, _) in candidates.into_iter().take(2) {
        let mid = bin_mid(bin_ids[i]);
        out.push(level(
            mid,
            "成交密集区",
            "sr",
            side_of(mid, close),
            Some("medium"),
            None,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// 2. 枢轴点 — classic pivot points
// ---------------------------------------------------------------------------

fn pivot_points(bars: &[KlineBar]) -> Vec<PriceLevel> {
    let Some(last) = bars.last() else {
        return vec![];
    };
    let (h, l, c) = (last.high, last.low, last.close);
    if !is_valid(h) || !is_valid(l) || !is_valid(c) {
        return vec![];
    }
    let p = (h + l + c) / 3.0;
    let r1 = 2.0 * p - l;
    let s1 = 2.0 * p - h;
    let r2 = p + (h - l);
    let s2 = p - (h - l);
    let r3 = h + 2.0 * (p - l);
    let s3 = l - 2.0 * (h - p);
    vec![
        level(p, "枢轴位 P", "pivot", "neutral", Some("strong"), Some(0)),
        level(
            r1,
            "压力位 R1",
            "pivot",
            "resistance",
            Some("medium"),
            Some(1),
        ),
        level(
            r2,
            "压力位 R2",
            "pivot",
            "resistance",
            Some("medium"),
            Some(2),
        ),
        level(
            r3,
            "压力位 R3",
            "pivot",
            "resistance",
            Some("weak"),
            Some(3),
        ),
        level(s1, "支撑位 S1", "pivot", "support", Some("medium"), Some(1)),
        level(s2, "支撑位 S2", "pivot", "support", Some("medium"), Some(2)),
        level(s3, "支撑位 S3", "pivot", "support", Some("weak"), Some(3)),
    ]
}

// ---------------------------------------------------------------------------
// 3. 前高前低 — historical extremes + recent swings
// ---------------------------------------------------------------------------

fn extreme_levels(bars: &[KlineBar]) -> Vec<PriceLevel> {
    let close = bars[bars.len() - 1].close;
    let mut out = vec![];

    // 60 / 250 day extremes — the 120 day window is covered by the 250.
    for n in [60usize, 250] {
        if bars.len() < n {
            continue;
        }
        let window = &bars[bars.len() - n..];
        let hi = window.iter().map(|b| b.high).fold(f64::MIN, f64::max);
        let lo = window.iter().map(|b| b.low).fold(f64::MAX, f64::min);
        if is_valid(hi) {
            out.push(level(
                hi,
                &format!("{n}日新高"),
                "extreme",
                "resistance",
                Some("strong"),
                None,
            ));
        }
        if is_valid(lo) {
            out.push(level(
                lo,
                &format!("{n}日新低"),
                "extreme",
                "support",
                Some("strong"),
                None,
            ));
        }
    }

    // Recent swing highs / lows — the two closest to the current price on
    // each side, so the level list doesn't explode.
    let win = 5usize;
    if bars.len() > win * 2 {
        let mut swing_highs = vec![];
        let mut swing_lows = vec![];
        for i in win..bars.len() - win {
            let window = &bars[i - win..=i + win];
            let max_high = window.iter().map(|b| b.high).fold(f64::MIN, f64::max);
            let min_low = window.iter().map(|b| b.low).fold(f64::MAX, f64::min);
            if bars[i].high == max_high {
                swing_highs.push(bars[i].high);
            }
            if bars[i].low == min_low {
                swing_lows.push(bars[i].low);
            }
        }

        let mut highs = aggregate_levels(&swing_highs, 0.01);
        highs.retain(|v| *v > close * 1.001);
        highs.sort_by(|a, b| {
            (a - close)
                .abs()
                .partial_cmp(&(b - close).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for v in highs.into_iter().take(2) {
            out.push(level(
                v,
                "前高",
                "extreme",
                "resistance",
                Some("medium"),
                None,
            ));
        }

        let mut lows = aggregate_levels(&swing_lows, 0.01);
        lows.retain(|v| *v < close * 0.999);
        lows.sort_by(|a, b| {
            (a - close)
                .abs()
                .partial_cmp(&(b - close).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for v in lows.into_iter().take(2) {
            out.push(level(v, "前低", "extreme", "support", Some("medium"), None));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 4. 布林带 / Keltner 通道 — moving channels
// ---------------------------------------------------------------------------

/// Bollinger band — MA20 ± 2σ.
fn boll_channel(bars: &[KlineBar]) -> Vec<PriceLevel> {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let ma20 = sma(&closes, 20);
    let sd20 = rolling_std(&closes, 20);
    let (Some(ma), Some(sd)) = (
        ma20.last().copied().flatten(),
        sd20.last().copied().flatten(),
    ) else {
        return vec![];
    };
    let close = bars[bars.len() - 1].close;
    let upper = ma + 2.0 * sd;
    let lower = ma - 2.0 * sd;
    vec![
        level(
            upper,
            "布林上轨",
            "boll",
            side_of(upper, close),
            Some("medium"),
            None,
        ),
        level(
            lower,
            "布林下轨",
            "boll",
            side_of(lower, close),
            Some("medium"),
            None,
        ),
        level(
            ma,
            "布林中轨",
            "boll",
            side_of(ma, close),
            Some("medium"),
            None,
        ),
    ]
}

/// Keltner channel — MA(window) ± n×ATR.
fn keltner_band(
    bars: &[KlineBar],
    window: usize,
    n: f64,
    label_short: &str,
    type_key: &str,
) -> Vec<PriceLevel> {
    if bars.len() < 20 {
        return vec![];
    }
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let ma = sma(&closes, window);
    let atr = atr14(bars);
    let (Some(ma), Some(atr)) = (ma.last().copied().flatten(), atr.last().copied().flatten())
    else {
        return vec![];
    };
    let close = bars[bars.len() - 1].close;
    let upper = ma + n * atr;
    let lower = ma - n * atr;
    vec![
        level(
            upper,
            &format!("{label_short}通道上轨"),
            type_key,
            side_of(upper, close),
            Some("medium"),
            None,
        ),
        level(
            lower,
            &format!("{label_short}通道下轨"),
            type_key,
            side_of(lower, close),
            Some("medium"),
            None,
        ),
    ]
}

// ---------------------------------------------------------------------------
// 5. ATR 通道 — close ± n×ATR
// ---------------------------------------------------------------------------

fn atr_stops(bars: &[KlineBar]) -> Vec<PriceLevel> {
    if bars.is_empty() {
        return vec![];
    }
    let close = bars[bars.len() - 1].close;
    let atr = atr14(bars);
    let Some(atr) = atr.last().copied().flatten() else {
        return vec![];
    };
    if !is_valid(close) || !is_valid(atr) {
        return vec![];
    }
    vec![
        level(
            close + 2.0 * atr,
            "ATR 上轨(+2)",
            "atr_stop",
            "resistance",
            Some("medium"),
            None,
        ),
        level(
            close + 1.5 * atr,
            "ATR 上轨(+1.5)",
            "atr_stop",
            "resistance",
            Some("weak"),
            None,
        ),
        level(
            close - 1.5 * atr,
            "ATR 下轨(-1.5)",
            "atr_stop",
            "support",
            Some("weak"),
            None,
        ),
        level(
            close - 2.0 * atr,
            "ATR 下轨(-2)",
            "atr_stop",
            "support",
            Some("medium"),
            None,
        ),
    ]
}

// ---------------------------------------------------------------------------
// 6. 缺口位 — unfilled gaps
// ---------------------------------------------------------------------------

/// Gaps that were never filled afterwards.
///
/// An up gap is a day whose low sits above the previous high; a down gap
/// is the mirror image. A gap stops counting as support / resistance once
/// a later candle's range covers it — the price has traded through the
/// vacuum.
fn gap_levels(bars: &[KlineBar], lookback: usize) -> Vec<PriceLevel> {
    if bars.len() < 5 {
        return vec![];
    }
    let start = bars.len().saturating_sub(lookback);
    let window = &bars[start..];
    let close = bars[bars.len() - 1].close;

    let mut up_gaps: Vec<(usize, f64, f64)> = vec![];
    let mut down_gaps: Vec<(usize, f64, f64)> = vec![];
    for i in 1..window.len() {
        let (prev, cur) = (&window[i - 1], &window[i]);
        if !is_valid(cur.high) || !is_valid(cur.low) || !is_valid(prev.high) || !is_valid(prev.low)
        {
            continue;
        }
        if cur.low > prev.high {
            up_gaps.push((i, prev.high, cur.low));
        } else if cur.high < prev.low {
            down_gaps.push((i, cur.high, prev.low));
        }
    }

    let unfilled = |gaps: &[(usize, f64, f64)]| -> Vec<f64> {
        let mut mids = vec![];
        for (i, g_lo, g_hi) in gaps {
            let filled = window
                .iter()
                .skip(i + 1)
                .any(|b| b.low <= *g_hi && b.high >= *g_lo);
            if !filled {
                mids.push((g_lo + g_hi) / 2.0);
            }
        }
        let mut agg = aggregate_levels(&mids, 0.005);
        agg.sort_by(|a, b| {
            (a - close)
                .abs()
                .partial_cmp(&(b - close).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        agg.into_iter().take(3).collect()
    };

    let mut out = vec![];
    for mid in unfilled(&up_gaps) {
        out.push(level(
            mid,
            "向上缺口",
            "gap",
            side_of(mid, close),
            Some("medium"),
            None,
        ));
    }
    for mid in unfilled(&down_gaps) {
        out.push(level(
            mid,
            "向下缺口",
            "gap",
            side_of(mid, close),
            Some("medium"),
            None,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// 7. 斐波那契 — retracement levels
// ---------------------------------------------------------------------------

fn fibonacci_levels(bars: &[KlineBar], window: usize) -> Vec<PriceLevel> {
    if bars.len() < 10 {
        return vec![];
    }
    let start = bars.len().saturating_sub(window);
    let window = &bars[start..];
    let close = bars[bars.len() - 1].close;

    let hi_pos = window
        .iter()
        .enumerate()
        .max_by(|a, b| {
            a.1.high
                .partial_cmp(&b.1.high)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    let lo_pos = window
        .iter()
        .enumerate()
        .min_by(|a, b| {
            a.1.low
                .partial_cmp(&b.1.low)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    let hi = window[hi_pos].high;
    let lo = window[lo_pos].low;
    if !is_valid(hi) || !is_valid(lo) || hi <= lo {
        return vec![];
    }
    let range = hi - lo;
    // The swing direction decides which end the retracement starts from.
    let up_trend = hi_pos > lo_pos;

    let mut out = vec![];
    for ratio in [0.236, 0.382, 0.5, 0.618, 0.786] {
        let value = if up_trend {
            hi - range * ratio
        } else {
            lo + range * ratio
        };
        out.push(level(
            value,
            &format!("Fib {:.1}%", ratio * 100.0),
            "fib",
            side_of(value, close),
            Some("medium"),
            None,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// 8. 整数关口 — round numbers
// ---------------------------------------------------------------------------

/// Psychological round numbers near the current price. The step scales
/// with the price level: 0.5 below 10, 1 below 20, 5 below 100, 10 below
/// 500 and 50 above.
fn round_numbers(bars: &[KlineBar], pct: f64, max_count: usize) -> Vec<PriceLevel> {
    if bars.is_empty() {
        return vec![];
    }
    let close = bars[bars.len() - 1].close;
    if !is_valid(close) {
        return vec![];
    }
    let step = if close < 10.0 {
        0.5
    } else if close < 20.0 {
        1.0
    } else if close < 100.0 {
        5.0
    } else if close < 500.0 {
        10.0
    } else {
        50.0
    };

    let lo = close * (1.0 - pct);
    let hi = close * (1.0 + pct);
    let mut candidates = vec![];
    let mut v = (lo / step).ceil() * step;
    while v <= hi {
        if v > 0.0 {
            candidates.push(v);
        }
        v += step;
    }
    candidates.sort_by(|a, b| {
        (a - close)
            .abs()
            .partial_cmp(&(b - close).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut out = vec![];
    for v in candidates.into_iter().take(max_count) {
        // Levels closer than 1% carry no information.
        if (v - close).abs() / close < 0.01 {
            continue;
        }
        out.push(level(
            v,
            &format!("整数关口 {}", trim_float(v)),
            "round",
            side_of(v, close),
            Some("weak"),
            None,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Indicator helpers
// ---------------------------------------------------------------------------

/// Population standard deviation over a rolling window.
fn rolling_std(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    for i in (period - 1)..values.len() {
        let window = &values[i + 1 - period..=i];
        let mean = window.iter().sum::<f64>() / period as f64;
        let var = window.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / period as f64;
        out[i] = Some(var.sqrt());
    }
    out
}

/// Average true range over 14 periods (Wilder smoothing).
fn atr14(bars: &[KlineBar]) -> Vec<Option<f64>> {
    const PERIOD: usize = 14;
    let mut out = vec![None; bars.len()];
    if bars.len() <= PERIOD {
        return out;
    }
    let mut trs: Vec<f64> = Vec::with_capacity(bars.len());
    for (i, bar) in bars.iter().enumerate() {
        let prev_close = if i == 0 { bar.close } else { bars[i - 1].close };
        let tr = (bar.high - bar.low)
            .max((bar.high - prev_close).abs())
            .max((bar.low - prev_close).abs());
        trs.push(tr);
    }
    // Seed with the simple average of the first PERIOD true ranges, then
    // smooth with Wilder's recurrence.
    let mut atr = trs[1..=PERIOD].iter().sum::<f64>() / PERIOD as f64;
    out[PERIOD] = Some(atr);
    for i in (PERIOD + 1)..bars.len() {
        atr = (atr * (PERIOD as f64 - 1.0) + trs[i]) / PERIOD as f64;
        out[i] = Some(atr);
    }
    out
}

/// `ma ± factor * other`, element-wise.
fn zip_add(ma: &[Option<f64>], other: &[Option<f64>], factor: f64) -> Vec<Option<f64>> {
    ma.iter()
        .zip(other.iter())
        .map(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => Some(a + factor * b),
            _ => None,
        })
        .collect()
}

/// `base ± factor * other`, element-wise — base is always defined.
fn zip_add_f64(base: &[f64], other: &[Option<f64>], factor: f64) -> Vec<Option<f64>> {
    base.iter()
        .zip(other.iter())
        .map(|(a, b)| b.map(|b| a + factor * b))
        .collect()
}

/// MA ± n×ATR.
fn channel(ma: &[Option<f64>], atr: &[Option<f64>], n: f64) -> BandSeries {
    BandSeries {
        upper: zip_add(ma, atr, n),
        lower: zip_add(ma, atr, -n),
        mid: None,
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn level(
    value: f64,
    label: &str,
    level_type: &str,
    side: &str,
    strength: Option<&str>,
    rank: Option<u8>,
) -> PriceLevel {
    PriceLevel {
        value: (value * 100.0).round() / 100.0,
        label: label.to_string(),
        level_type: level_type.to_string(),
        side: side.to_string(),
        strength: strength.map(|s| s.to_string()),
        rank,
    }
}

/// Direction of a level relative to the current price.
fn side_of(value: f64, close: f64) -> &'static str {
    if value > close * 1.001 {
        "resistance"
    } else if value < close * 0.999 {
        "support"
    } else {
        "neutral"
    }
}

/// A finite, positive number.
fn is_valid(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

/// Merge levels closer than `tol` into one, keeping the most recent value.
fn aggregate_levels(values: &[f64], tol: f64) -> Vec<f64> {
    if values.is_empty() {
        return vec![];
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![sorted[0]];
    for v in sorted.into_iter().skip(1) {
        let idx = out.len() - 1;
        let last = out[idx];
        if (v - last).abs() / last <= tol {
            out[idx] = v;
        } else {
            out.push(v);
        }
    }
    out
}

/// Trim trailing zeros — `7.5` stays `7.5`, `8` stays `8`.
fn trim_float(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(ts: &str, open: f64, high: f64, low: f64, close: f64, volume: i64) -> KlineBar {
        KlineBar {
            ts: ts.to_string(),
            open,
            high,
            low,
            close,
            volume,
            amount: close * volume as f64,
        }
    }

    /// 30 flat bars around 10, used by the tests that only need history.
    fn flat_bars(n: usize) -> Vec<KlineBar> {
        (0..n)
            .map(|i| {
                bar(
                    &format!("2026-01-{:02}", i + 1),
                    10.0,
                    10.5,
                    9.5,
                    10.0,
                    1000,
                )
            })
            .collect()
    }

    #[test]
    fn pivot_points_follow_the_classic_formula() {
        let bars = vec![bar("2026-01-01", 10.0, 12.0, 8.0, 11.0, 100)];
        let levels = pivot_points(&bars);
        assert_eq!(levels.len(), 7);
        // P = (12 + 8 + 11) / 3
        assert_eq!(levels[0].value, 10.33);
        assert_eq!(levels[0].label, "枢轴位 P");
        assert_eq!(levels[0].side, "neutral");
        assert_eq!(levels[0].rank, Some(0));
        // R1 = 2P - L, S1 = 2P - H
        assert_eq!(levels[1].value, 12.67);
        assert_eq!(levels[1].label, "压力位 R1");
        assert_eq!(levels[1].rank, Some(1));
        assert_eq!(levels[4].value, 8.67);
        assert_eq!(levels[4].label, "支撑位 S1");
    }

    #[test]
    fn side_follows_the_current_price() {
        assert_eq!(side_of(11.0, 10.0), "resistance");
        assert_eq!(side_of(9.0, 10.0), "support");
        assert_eq!(side_of(10.0, 10.0), "neutral");
        // The 0.1% band around the price counts as neutral.
        assert_eq!(side_of(10.005, 10.0), "neutral");
    }

    #[test]
    fn round_numbers_scale_the_step_with_the_price() {
        // Below 10 → 0.5 steps.
        let bars = vec![bar("2026-01-01", 7.0, 7.2, 6.8, 7.0, 100)];
        let levels = round_numbers(&bars, 0.10, 8);
        assert!(levels.iter().all(|l| l.value % 0.5 == 0.0));
        // 60 → 5 steps.
        let bars = vec![bar("2026-01-01", 60.0, 61.0, 59.0, 60.0, 100)];
        let levels = round_numbers(&bars, 0.10, 8);
        assert!(levels.iter().all(|l| l.value % 5.0 == 0.0));
        // Levels within 1% of the price are dropped.
        assert!(levels.iter().all(|l| (l.value - 60.0).abs() / 60.0 >= 0.01));
    }

    #[test]
    fn fibonacci_follows_the_swing_direction() {
        // Uptrend: the high comes after the low → retracement from the high.
        let mut bars = vec![bar("2026-01-01", 10.0, 10.5, 9.5, 10.0, 100)];
        for i in 0..12 {
            bars.push(bar(
                &format!("2026-02-{:02}", i + 1),
                11.0,
                12.0,
                10.8,
                11.8,
                100,
            ));
        }
        let levels = fibonacci_levels(&bars, 120);
        assert_eq!(levels.len(), 5);
        // 23.6% retracement of a 12.0 - 9.5 range measured from the high.
        assert_eq!(levels[0].value, 11.41);
        // Deeper retracements sit lower.
        assert!(levels[0].value > levels[1].value);
    }

    #[test]
    fn only_unfilled_gaps_are_reported() {
        // Day 2 gaps up above day 1 and is never filled.
        let bars = vec![
            bar("2026-01-01", 10.0, 10.5, 9.5, 10.0, 100),
            bar("2026-01-02", 11.0, 12.0, 10.8, 11.5, 100),
            bar("2026-01-03", 11.0, 11.6, 10.9, 11.2, 100),
            bar("2026-01-04", 11.0, 11.7, 11.0, 11.3, 100),
            bar("2026-01-05", 11.0, 11.8, 11.0, 11.4, 100),
        ];
        let levels = gap_levels(&bars, 120);
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].label, "向上缺口");
        // The gap spans 10.5 → 10.8, so its midpoint is 10.65.
        assert_eq!(levels[0].value, 10.65);

        // A gap that a later candle trades back through is not a level.
        let mut filled = bars.clone();
        filled.push(bar("2026-01-06", 10.0, 11.0, 9.8, 10.2, 100));
        assert!(gap_levels(&filled, 120).is_empty());
    }

    #[test]
    fn aggregate_levels_merges_neighbours() {
        let merged = aggregate_levels(&[10.0, 10.05, 10.2], 0.01);
        assert_eq!(merged.len(), 2);
        // The cluster keeps the most recent value.
        assert_eq!(merged[0], 10.05);
        assert_eq!(merged[1], 10.2);
    }

    #[test]
    fn chip_distribution_finds_the_high_volume_cluster() {
        // 40 bars: most of the volume trades around 10, a little around 20.
        let mut bars = Vec::new();
        for i in 0..40 {
            let (high, low, close, volume) = if i % 4 == 0 {
                (20.5, 19.5, 20.0, 100)
            } else {
                (10.5, 9.5, 10.0, 5000)
            };
            bars.push(bar(
                &format!("2026-01-{:02}", i + 1),
                close,
                high,
                low,
                close,
                volume,
            ));
        }
        let levels = support_resistance(&bars, None, CHIP_BINS);
        assert!(!levels.is_empty());
        assert_eq!(levels[0].label, "成交密集区(POC)");
        // The POC sits in the 10 block, not in the 20 block.
        assert!(levels[0].value < 15.0);
    }

    #[test]
    fn turnover_decay_moves_the_poc_towards_the_recent_range() {
        // 25 days around 30, then 15 days around 10.
        let mut bars = Vec::new();
        for i in 0..40 {
            let price = if i < 25 { 30.0 } else { 10.0 };
            bars.push(bar(
                &format!("2026-01-{:02}", i + 1),
                price,
                price + 0.5,
                price - 0.5,
                price,
                1000,
            ));
        }
        // Without decay the old 30 block keeps most of the chips.
        let plain = support_resistance(&bars, None, CHIP_BINS);
        // With a 5% daily turnover the old chips fade away.
        let turnovers = vec![5.0f64; 40];
        let decayed = support_resistance(&bars, Some(&turnovers), CHIP_BINS);
        assert!(plain[0].value > 20.0);
        assert!(decayed[0].value < 20.0);
    }

    #[test]
    fn atr_is_the_wilder_average_of_true_range() {
        // Constant 2.0 range → ATR settles at 2.0.
        let mut bars = Vec::new();
        for i in 0..30 {
            bars.push(bar(
                &format!("2026-01-{:02}", i + 1),
                10.0,
                11.0,
                9.0,
                10.0,
                100,
            ));
        }
        let atr = atr14(&bars);
        let last = atr.last().copied().flatten().expect("atr");
        assert!((last - 2.0).abs() < 1e-9);
    }

    #[test]
    fn series_vectors_align_with_the_bars() {
        let bars = flat_bars(60);
        let series = build_series(&bars);
        let boll = series.boll.expect("boll series");
        assert_eq!(boll.upper.len(), bars.len());
        assert_eq!(boll.lower.len(), bars.len());
        // The first 19 samples have no MA20 yet.
        assert!(boll.upper[..19].iter().all(|v| v.is_none()));
        assert!(boll.upper[19].is_some());
        let atr = series.atr.expect("atr series");
        assert_eq!(atr.stop_loss.len(), bars.len());
    }

    #[test]
    fn date_filter_restricts_the_analysis_window() {
        let bars = vec![
            bar("2026-01-05", 10.0, 10.5, 9.5, 10.0, 100),
            bar("2026-02-10", 11.0, 11.5, 10.5, 11.0, 100),
            bar("2026-03-15", 12.0, 12.5, 11.5, 12.0, 100),
        ];
        let filtered = filter_by_date(bars, Some("2026-02-01"), Some("2026-03-01"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].ts, "2026-02-10");
    }

    #[test]
    fn every_group_is_present_even_without_data() {
        let levels = compute_levels(&[], None);
        assert_eq!(levels.len(), LEVEL_TYPES.len());
        assert!(levels.values().all(|v| v.is_empty()));
    }

    #[test]
    fn extremes_need_enough_history() {
        let bars = flat_bars(30);
        let levels = extreme_levels(&bars);
        // Only the swing points — the 60 / 250 day windows are too short.
        assert!(levels
            .iter()
            .all(|l| l.label == "前高" || l.label == "前低"));
    }
}
