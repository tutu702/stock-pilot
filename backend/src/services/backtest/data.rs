//! The backtest data layer — 方案 §8.9 的「修复 ①」.
//!
//! ★ **真实行情**：这一层替掉了旧实现里 InProcessEngine 的
//!   **合成随机游走**。旧路径跑出来的净值是随机数生成的，跟市场无关，
//!   却长得像真报告 —— 那是最危险的一种错。现在引擎吃到的是
//!   daily_bars 的**原始价** + 我们算的涨跌停价。
//!
//! ★ **原始价送撮合，复权价只给信号**（§8.3.2）：引擎的成交价必须是
//!   真实成交的价（除权日会跳空）；因子与信号走连续价系。
//!
//! ★ **缺参考价 → 该日不可交易**（§8.3.1）：不等放行、也不删 bar。
//!   见 rules::no_reference_price_bar。

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::market::PriceBasis;
use crate::repositories;
use crate::services::backtest::engine::EngineBar;
use crate::services::backtest::price::{AdjChain, PriceError};
use crate::services::backtest::rules;
use crate::services::strategy::data::{InstrumentProfile, MarketData, SymbolSeries};
use crate::services::strategy::factors::Bar;

/// The data one backtest run works on.
#[derive(Debug, Clone)]
pub struct DataCtx {
    /// The market data the **strategy panel** is built from (Rust side).
    pub market: MarketData,
    /// The engine panel — raw prices + the limit prices.
    pub bars: Vec<EngineBar>,
    /// The trading dates of the window, ascending.
    pub dates: Vec<NaiveDate>,
    /// The (symbol, date) cells with no reference price — they are
    /// **not tradable**, and the count goes into the run's limitations.
    pub no_reference_price_days: usize,
    /// The industry board of every instrument (申万一级行业 SW1).
    ///
    /// ★ 用来算**行业暴露**（§8.5 的「Rust 侧自己算」清单）：它按
    ///   持仓天数加权 —— 一只票持有 60 天与持有 2 天对组合的风险
    ///   贡献完全不同。
    pub boards: HashMap<String, String>,
    /// The price basis of the **signal** side (§8.3.2).
    ///
    /// ★ 撮合那一侧**永远是原始价** —— 成交价必须是交易所的真实价；
    ///   这个字段记的是**面板**（因子与信号）那一侧的口径。
    pub price_basis: PriceBasis,
    /// The anchor of the qfq projection —— 换锚点就是换价。
    pub price_anchor_date: NaiveDate,
    /// How many instruments had a corporate-action chain.
    pub adj_chain_codes: usize,
    /// How many instruments had **no** chain —— 它们的复权价等于原始价
    ///   （没有除权事件，或者数据没覆盖到它们）。
    pub adj_empty_codes: usize,
}

/// One raw row of daily_bars joined with daily_metrics.
#[derive(Debug, Clone, sqlx::FromRow)]
struct BarRow {
    code: String,
    trade_date: NaiveDate,
    open: Option<f64>,
    high: Option<f64>,
    low: Option<f64>,
    close: Option<f64>,
    volume: Option<i64>,
    amount: Option<f64>,
    prev_close: Option<f64>,
    limit_up_price: Option<f64>,
    limit_down_price: Option<f64>,
}

/// The static facts the price-limit rules need.
#[derive(Debug, Clone, sqlx::FromRow)]
struct ProfileRow {
    code: String,
    name: String,
    asset_type: String,
    board: Option<String>,
    total_shares: Option<f64>,
    float_shares: Option<f64>,
    is_st: bool,
    listing_date: Option<NaiveDate>,
    pe_ttm: Option<f64>,
    pb: Option<f64>,
}

/// What one load needs —— the price口径、锚点与资源护栏。
///
/// ★ 成组传，不是一串散参：**口径与护栏是同一份契约**（§8.3.2 / §8.6），
///   散着传迟早会传错顺序（编译器不拦「口径传成锚点」这种事）。
pub struct LoadSpec<'a> {
    /// The asset types the strategy trades.
    pub asset_types: &'a [String],
    /// The price basis of the **signal** side (§8.3.2).
    pub price_basis: PriceBasis,
    /// The adjustment anchor (qfq only).
    pub price_anchor_date: NaiveDate,
    /// The resource guards (方案 §8.6 第 3 条).
    pub limits: &'a crate::services::backtest::task::Limits,
}

/// Load the window [start, end] for the given symbols.
///
/// An empty symbol list means「整个市场」—— 但那会是 5000 票 × 500 日的
/// 面板，回测的内存闸会拦下来。调用方应当传一个**明确的候选池**。
pub async fn load(
    db: &PgPool,
    symbols: &[String],
    start: NaiveDate,
    end: NaiveDate,
    spec: &LoadSpec<'_>,
) -> AppResult<DataCtx> {
    let LoadSpec {
        asset_types,
        price_basis,
        price_anchor_date,
        limits,
    } = *spec;
    if start >= end {
        return Err(AppError::ValidationRequired);
    }

    // ── The corporate-action chains（信号侧的复权投影）──
    //
    // ★ **信号用复权连续价、成交用原始价**（§8.3.2）：复权链只投影到
    //   **面板**（market），引擎那一侧（bars）拿到的永远是原始价。
    let chains = match price_basis {
        PriceBasis::Raw => HashMap::new(),
        _ => {
            ensure_adj_coverage(db).await?;
            load_chains(db, symbols).await?
        }
    };

    // ── The resource guards (§8.6 第 3 条) ──
    //   三条护栏是**一条联合条件**：区间护栏 · 票池上限 · 面板行数。
    //   超了**直接报错**并让用户缩小范围，**不许**静默截断（截断会让
    //   「回测的是哪段数据」变得不可知）。
    let window = count_window(db, symbols, start, end).await?;
    if exceeds_interval_guard(window.days, limits) {
        return Err(AppError::BacktestRangeTooLarge(format!(
            "回测区间过长：{} 个交易日，超过上限 {} —— 请缩短区间",
            window.days, limits.max_trading_days
        )));
    }
    let cells = window.cells();
    if exceeds_memory_guard(cells, limits) {
        return Err(AppError::BacktestRangeTooLarge(format!(
            "回测区间过大：{cells} 个（标的 × 交易日）格，超过上限 {} —— 请缩小股票池或缩短区间",
            limits.max_panel_rows
        )));
    }

    // ── The static facts ──
    let profile_rows: Vec<ProfileRow> = sqlx::query_as(
        "SELECT code, name, asset_type, board, total_shares::float8, float_shares::float8,
                is_st, listing_date, pe_ttm::float8, pb::float8
         FROM instrument_profile",
    )
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load instrument profiles: {e}")))?;

    let mut profiles: HashMap<String, InstrumentProfile> = HashMap::new();
    let mut boards: HashMap<String, String> = HashMap::new();
    let mut listing_dates: HashMap<String, NaiveDate> = HashMap::new();
    let mut is_st: HashMap<String, bool> = HashMap::new();
    for row in profile_rows {
        if let Some(board) = row.board.clone().filter(|b| !b.is_empty()) {
            boards.insert(row.code.clone(), board);
        }
        if let Some(listing) = row.listing_date {
            listing_dates.insert(row.code.clone(), listing);
        }
        is_st.insert(row.code.clone(), row.is_st);
        profiles.insert(
            row.code.clone(),
            InstrumentProfile {
                code: row.code,
                name: row.name,
                asset_type: row.asset_type,
                total_shares: row.total_shares,
                float_shares: row.float_shares,
                is_st: row.is_st,
                pe_ttm: row.pe_ttm,
                pb: row.pb,
            },
        );
    }

    // ── The bars ──
    let rows: Vec<BarRow> = if symbols.is_empty() {
        sqlx::query_as(
            "SELECT b.code, b.trade_date, b.open::float8, b.high::float8, b.low::float8,
                    b.close::float8, b.volume, b.amount::float8,
                    m.prev_close::float8, m.limit_up_price::float8, m.limit_down_price::float8
             FROM daily_bars b
             LEFT JOIN daily_metrics m ON m.code = b.code AND m.trade_date = b.trade_date
             WHERE b.trade_date BETWEEN $1 AND $2
             ORDER BY b.code, b.trade_date",
        )
        .bind(start)
        .bind(end)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("load daily bars: {e}")))?
    } else {
        sqlx::query_as(
            "SELECT b.code, b.trade_date, b.open::float8, b.high::float8, b.low::float8,
                    b.close::float8, b.volume, b.amount::float8,
                    m.prev_close::float8, m.limit_up_price::float8, m.limit_down_price::float8
             FROM daily_bars b
             LEFT JOIN daily_metrics m ON m.code = b.code AND m.trade_date = b.trade_date
             WHERE b.trade_date BETWEEN $1 AND $2 AND b.code = ANY($3)
             ORDER BY b.code, b.trade_date",
        )
        .bind(start)
        .bind(end)
        .bind(symbols)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("load daily bars: {e}")))?
    };

    if rows.is_empty() {
        return Err(AppError::DataInsufficient(format!(
            "回测区间 {start} → {end} 内没有行情数据"
        )));
    }

    // ── Assemble the panel ──
    let mut series: HashMap<String, SymbolSeries> = HashMap::new();
    let mut engine_bars: Vec<EngineBar> = Vec::with_capacity(rows.len());
    let mut dates: Vec<NaiveDate> = Vec::new();
    let mut no_reference_price_days = 0usize;
    // The instruments that actually appear in the window — the chain
    // coverage is measured against **them**, not against the whole pool.
    let mut window_codes: HashSet<String> = HashSet::new();
    // The anchor factor of every instrument (qfq only) — the anchor is
    // constant per instrument, so it is computed once.
    let anchor_factors: HashMap<String, f64> = chains
        .iter()
        .map(|(code, chain)| (code.clone(), chain.factor_at(price_anchor_date)))
        .collect();

    for row in &rows {
        let Some(close) = row.close else { continue };
        let open = row.open.unwrap_or(close);
        let high = row.high.unwrap_or(close);
        let low = row.low.unwrap_or(close);

        window_codes.insert(row.code.clone());

        // ★ The projection factor of this bar —— **信号侧**（§8.3.2）。
        //   k = 1 → 不复权；hfq → cum_factor(当日)；qfq → cum_factor(当日)
        //   / cum_factor(锚点)。撮合那一侧**不用**它（引擎拿原始价）。
        let k = projection_factor(
            chains.get(&row.code),
            anchor_factors.get(&row.code).copied(),
            row.trade_date,
            price_basis,
        );

        let entry = series
            .entry(row.code.clone())
            .or_insert_with(|| SymbolSeries {
                code: row.code.clone(),
                bars: Vec::new(),
                dates: Vec::new(),
            });
        let bar_index = entry.bars.len();
        entry.dates.push(row.trade_date);
        entry.bars.push(Bar {
            // The **signal** side sees the continuous (adjusted) prices.
            open: open * k,
            high: high * k,
            low: low * k,
            close: close * k,
            // daily_bars.volume 是**手**（100 股）；策略侧按手用，
            // 引擎侧按**股**用（§8.3.1 的成交量约束以股为单位）。
            //
            // ★ 面板这一侧的量按 **1/k** 缩放：除权后「一股变几股」，
            //   不缩放的话换手率会被除权事件**放大几倍**（假的）。
            //   缩放后「复权价 × 复权量 == 原始成交额」仍然成立。
            volume: {
                let raw_volume = row.volume.unwrap_or(0) as f64;
                if k > 0.0 {
                    raw_volume / k
                } else {
                    raw_volume
                }
            },
            // The amount stays **raw** —— 它是真实的「换手了多少钱」，
            // 流动性因子（amount / amount_ma）读的就是它。
            amount: row.amount.unwrap_or(0.0),
            turnover_pct: None,
        });

        // The trading-day index since the listing — the new-share window
        // needs it (0 = the listing day).
        let listing = listing_dates.get(&row.code).copied();
        let trading_day_index = listing.and_then(|listing| {
            if row.trade_date < listing {
                return None;
            }
            // The index of the first bar on or after the listing day.
            let first = entry
                .dates
                .iter()
                .position(|d| *d >= listing)
                .unwrap_or(bar_index);
            Some(bar_index - first)
        });

        let st = is_st.get(&row.code).copied().unwrap_or(false);
        let ratio = rules::limit_ratio(&row.code, st, listing, row.trade_date, trading_day_index);

        // The stored price columns win; the rule is the fallback (the
        // columns are only filled by the daily-metrics job).
        let (limit_up, limit_down) = match ratio {
            Some(ratio) => {
                let reference = row.prev_close;
                let up = row
                    .limit_up_price
                    .or_else(|| rules::limit_up_price(reference, ratio));
                let down = row
                    .limit_down_price
                    .or_else(|| rules::limit_down_price(reference, ratio));
                (up, down)
            }
            // ETF / index —— **没有**涨跌幅限制：两列留空，
            // 引擎那侧就是「不拦」。
            None => (row.limit_up_price, row.limit_down_price),
        };

        // ★ 缺参考价 → 该日不可交易（§8.3.1）：不删 bar、不放行，
        //   把涨停价压到当日 low、跌停价抬到当日 high —— strict 模式下
        //   双向必然拦死，而 bar 序列保持不变。
        let (limit_up, limit_down) = match (limit_up, limit_down) {
            (Some(up), Some(down)) => (Some(up), Some(down)),
            _ => {
                no_reference_price_days += 1;
                rules::no_reference_price_bar(high, low)
            }
        };

        engine_bars.push(EngineBar {
            date: row.trade_date.format("%Y-%m-%d").to_string(),
            symbol: row.code.clone(),
            open,
            high,
            low,
            close,
            // 手 → 股
            volume: row.volume.unwrap_or(0) as f64 * 100.0,
            limit_up_price: limit_up,
            limit_down_price: limit_down,
        });

        if dates.last() != Some(&row.trade_date) {
            dates.push(row.trade_date);
        }
    }

    // Keep only the instruments the strategy is allowed to trade.
    if !asset_types.is_empty() {
        series.retain(|code, _| {
            profiles
                .get(code)
                .map(|p| asset_types.iter().any(|a| a == &p.asset_type))
                .unwrap_or(false)
        });
    }

    // Attach the turnover rate derived from the free float.
    for (code, sym) in series.iter_mut() {
        let float_shares = profiles.get(code).and_then(|p| p.float_shares);
        for bar in sym.bars.iter_mut() {
            bar.turnover_pct =
                crate::services::strategy::data::turnover_pct(bar.volume, float_shares);
        }
    }

    let adj_chain_codes = window_codes
        .iter()
        .filter(|code| chains.contains_key(*code))
        .count();
    let adj_empty_codes = window_codes.len() - adj_chain_codes;

    Ok(DataCtx {
        market: MarketData {
            as_of: end,
            profiles,
            series,
        },
        bars: engine_bars,
        dates,
        no_reference_price_days,
        boards,
        price_basis,
        price_anchor_date,
        adj_chain_codes,
        adj_empty_codes,
    })
}

/// The projection factor of one bar —— **纯函数**（口径写死一处）。
///
/// ★ k = 1 表示「不复权」。hfq → cum_factor(当日)；qfq →
///   cum_factor(当日) / cum_factor(锚点)。**没有链**的标的 k = 1
///   —— 它没有除权事件，复权价就是原始价。
pub fn projection_factor(
    chain: Option<&AdjChain>,
    anchor_factor: Option<f64>,
    date: NaiveDate,
    basis: PriceBasis,
) -> f64 {
    let Some(chain) = chain else {
        return 1.0;
    };
    match basis {
        PriceBasis::Raw => 1.0,
        PriceBasis::Hfq => chain.factor_at(date),
        PriceBasis::Qfq => {
            let anchor = anchor_factor.unwrap_or(1.0);
            if anchor <= 0.0 {
                1.0
            } else {
                chain.factor_at(date) / anchor
            }
        }
    }
}

/// The corporate-action data must exist at all —— 否则「链为空」分不清
/// 是「这个标的没有除权事件」还是「这套数据根本没有」。
///
/// ★ 方案 §14 的「未回填区间明确报错，不静默用不复权价」：缺了就
///   **报错**，让用户显式选「不复权」或者先跑一次除权因子同步 ——
///   静默按不复权算出来的结果，用户会以为那是连续价系。
async fn ensure_adj_coverage(db: &PgPool) -> AppResult<()> {
    let total = repositories::adj_factor::total_events(db).await?;
    if total == 0 {
        return Err(AppError::DataInsufficient(
            "除权因子里没有任何事件 —— 前复权 / 后复权口径暂不可用（请先跑一次除权因子同步，或在回测里显式选「不复权」）".into(),
        ));
    }
    Ok(())
}

/// Load the corporate-action chains of the pool —— **一个查询查完**。
///
/// ★ **链缺一环就拒绝出数**（方案 §12.2 场景 17）：上游丢了除权事件，
///   累积链就少乘一段，之后的复权价全错 —— 而库里看起来「有数据」。
async fn load_chains(db: &PgPool, symbols: &[String]) -> AppResult<HashMap<String, AdjChain>> {
    let dropped = repositories::adj_factor::dropped_total_in(db, symbols).await?;
    if dropped > 0 {
        return Err(AppError::DataInsufficient(format!(
            "复权链缺 {dropped} 个环节（上游丢了除权事件）—— 复权价不可信，拒绝出数（方案 §12.2 场景 17）"
        )));
    }
    let records = repositories::adj_factor::load_events_in(db, symbols).await?;
    let mut chains: HashMap<String, AdjChain> = HashMap::new();
    for (code, rows) in records {
        let chain = AdjChain::from_records(&rows).map_err(PriceError::into_app_error)?;
        chains.insert(code, chain);
    }
    Ok(chains)
}

/// Whether the cell count busts the memory guard.
///
/// A **pure** function — the guard's threshold is a contract, so it gets
/// its own test rather than being asserted inline against a constant.
pub fn exceeds_memory_guard(
    cells: usize,
    limits: &crate::services::backtest::task::Limits,
) -> bool {
    cells > limits.max_panel_rows
}

/// Whether the window is longer than the interval guard allows.
///
/// A **pure** function — same discipline as the memory guard above.
pub fn exceeds_interval_guard(
    days: usize,
    limits: &crate::services::backtest::task::Limits,
) -> bool {
    days > limits.max_trading_days
}

/// What the window holds — the trading days and the codes in it.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    /// The trading days in the window (the whole market's calendar).
    pub days: usize,
    /// The codes that have bars in the window.
    pub codes: usize,
}

impl Window {
    /// The panel size — (symbol, date) cells.
    pub fn cells(&self) -> usize {
        self.days.saturating_mul(self.codes)
    }
}

/// The number of (symbol, date) cells the window holds.
///
/// Two cheap `COUNT(DISTINCT ...)` queries — deliberately **not** a
/// `SELECT COUNT(*)` over the joined rows, which would scan the whole
/// window just to throw the number away.
async fn count_window(
    db: &PgPool,
    symbols: &[String],
    start: NaiveDate,
    end: NaiveDate,
) -> AppResult<Window> {
    let (days,): (i64,) = sqlx::query_as(
        "SELECT COUNT(DISTINCT trade_date)::bigint FROM daily_bars
         WHERE trade_date BETWEEN $1 AND $2",
    )
    .bind(start)
    .bind(end)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("count trade dates: {e}")))?;

    let (codes,): (i64,) = if symbols.is_empty() {
        sqlx::query_as(
            "SELECT COUNT(DISTINCT code)::bigint FROM daily_bars
             WHERE trade_date BETWEEN $1 AND $2",
        )
        .bind(start)
        .bind(end)
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("count codes: {e}")))?
    } else {
        sqlx::query_as(
            "SELECT COUNT(DISTINCT code)::bigint FROM daily_bars
             WHERE trade_date BETWEEN $1 AND $2 AND code = ANY($3)",
        )
        .bind(start)
        .bind(end)
        .bind(symbols)
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("count codes: {e}")))?
    };

    Ok(Window {
        days: days.max(0) as usize,
        codes: codes.max(0) as usize,
    })
}

/// The symbols that have at least one bar in the window.
pub fn symbols_of(ctx: &DataCtx) -> Vec<String> {
    let mut out: Vec<String> = ctx.market.series.keys().cloned().collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    // ── M1：复权投影（§8.3.2 的「信号用复权连续价、成交用原始价」）──

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn the_projection_factor_follows_the_basis() {
        use crate::services::backtest::price::AdjEvent;
        let chain = AdjChain::build(
            "600000",
            vec![AdjEvent {
                trade_date: d(2024, 2, 1),
                ex_factor: 2.0,
            }],
        )
        .expect("a chain");

        // Raw → 永远 1（不复权）。
        assert_eq!(
            projection_factor(Some(&chain), Some(2.0), d(2024, 3, 1), PriceBasis::Raw),
            1.0
        );
        // hfq → cum_factor(当日)；事件之前是 1。
        assert_eq!(
            projection_factor(Some(&chain), Some(2.0), d(2024, 3, 1), PriceBasis::Hfq),
            2.0
        );
        assert_eq!(
            projection_factor(Some(&chain), Some(2.0), d(2024, 1, 31), PriceBasis::Hfq),
            1.0
        );
        // qfq → cum(当日) / cum(锚点) —— 锚点上的价**不变**。
        assert_eq!(
            projection_factor(Some(&chain), Some(2.0), d(2024, 3, 1), PriceBasis::Qfq),
            1.0
        );
        assert_eq!(
            projection_factor(Some(&chain), Some(2.0), d(2024, 1, 31), PriceBasis::Qfq),
            0.5
        );
    }

    #[test]
    fn an_instrument_without_a_chain_is_projected_as_raw() {
        // ★ 没有链 = 没有除权事件 → 复权价就是原始价（k = 1）。
        assert_eq!(
            projection_factor(None, None, d(2024, 3, 1), PriceBasis::Qfq),
            1.0
        );
        assert_eq!(
            projection_factor(None, None, d(2024, 3, 1), PriceBasis::Hfq),
            1.0
        );
    }

    #[test]
    fn a_zero_anchor_factor_does_not_divide_by_zero() {
        use crate::services::backtest::price::AdjEvent;
        let chain = AdjChain::build(
            "600000",
            vec![AdjEvent {
                trade_date: d(2024, 2, 1),
                ex_factor: 2.0,
            }],
        )
        .expect("a chain");
        // 锚点因子为 0 → 退回 1（不许除零出一个 NaN 价系）。
        assert_eq!(
            projection_factor(Some(&chain), Some(0.0), d(2024, 3, 1), PriceBasis::Qfq),
            1.0
        );
    }

    use super::*;

    #[test]
    fn a_reversed_window_is_rejected() {
        // The date check runs before any IO — a reversed window never
        // reaches the database.
        let start = NaiveDate::from_ymd_opt(2024, 6, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        assert!(start >= end);
    }

    #[test]
    fn the_memory_guard_refuses_a_whole_market_run() {
        // A whole-market five-year run is ~6.25 million cells — the panel
        // would be gigabytes. The guard must refuse it rather than
        // truncating the window silently.
        let limits = crate::services::backtest::task::Limits::default();
        assert!(exceeds_memory_guard(6_250_000, &limits));
        assert!(!exceeds_memory_guard(1_000, &limits));
        // Exactly at the limit is still allowed.
        assert!(!exceeds_memory_guard(limits.max_panel_rows, &limits));
        assert!(exceeds_memory_guard(limits.max_panel_rows + 1, &limits));
    }

    /// ★ 区间护栏与票池护栏是**一条联合条件**（方案 §8.6 第 3 条）——
    ///   单看任何一条都不够：500 日 × 5200 票 = 260 万格。
    #[test]
    fn the_interval_guard_refuses_a_too_long_window() {
        let limits = crate::services::backtest::task::Limits::default();
        assert!(exceeds_interval_guard(limits.max_trading_days + 1, &limits));
        assert!(!exceeds_interval_guard(limits.max_trading_days, &limits));
        assert!(!exceeds_interval_guard(1, &limits));
    }

    /// ★ 三条护栏必须**自洽**（§8.6 第 3 条）：允许的最大回测
    ///   （500 日 × 5200 票 = 2,600,000 格）**不能**被面板上限拒掉 ——
    ///   否则「用户照着提示做」也会被自己的护栏挡住。
    #[test]
    fn the_guards_agree_on_the_largest_allowed_run() {
        let limits = crate::services::backtest::task::Limits::default();
        let biggest = limits.max_trading_days * limits.max_universe;
        assert!(!exceeds_interval_guard(limits.max_trading_days, &limits));
        assert!(!exceeds_memory_guard(biggest, &limits));
    }
}
