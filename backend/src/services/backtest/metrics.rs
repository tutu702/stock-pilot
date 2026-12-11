//! 回测指标复算与交叉校验（方案 §8.5）。
//!
//! ★ **Rust 侧复算，AKQuant 的指标只作交叉校验。** 理由：指标口径必须
//!   由**我们**定死 —— 引擎的指标随版本变，而回测报告是对用户的承诺。
//!   AKQuant 的数只用来「交叉校验」：两边差得远，说明其中一边的口径或
//!   数据出了问题，值得报警。
//!
//! ★ **口径全部写死在这里**（§8.5 的要求）：
//!
//! | 指标 | 口径 |
//! | :--- | :--- |
//! | `total_return` | 末值 / 首值 − 1（**小数**） |
//! | `annualized` | (末值 / 首值)^(252 / 交易日数) − 1（**小数**，252 个交易日） |
//! | `max_drawdown` | max(1 − 净值 / 峰值)（**小数**） |
//! | `sharpe` | 日收益的均值 / 标准差 × √252（**已年化**） |
//! | `win_rate` | 盈利平仓笔数 / 平仓总笔数（**小数**） |
//! | `trade_count` | 平仓笔数 |
//! | `avg_holding_days` | 平均持仓根数 |
//!
//! ★ **AKQuant 的单位是它自己的**（实测，见 `docs/technical-plan/` 的
//!   探针）：`total_return_pct` 是**百分数**（2.0 表示 2%），
//!   `max_drawdown` 是**小数**（0.3 表示 30%），`annualized_return` 是
//!   **小数**。映射写在 `cross_check` 里，**不猜**。

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};

use super::types::{BacktestMetrics, EquityPoint, SymbolSummary, TradeRow, TradeSide};

/// The trading days per year — the annualisation factor.
pub const TRADING_DAYS_PER_YEAR: f64 = 252.0;

/// The tolerance of the cross-check (方案 §12.2).
pub const CROSS_CHECK_TOLERANCE: f64 = 1e-6;

/// One metric that differs between the two sides.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MetricMismatch {
    /// The metric's name.
    pub name: String,
    /// The Rust side's value.
    pub rust: f64,
    /// The engine's value (already converted to our units).
    pub engine: f64,
    /// The absolute difference.
    pub diff: f64,
}

/// Recompute the metrics from the equity curve and the trades.
///
/// ★ A **pure function** — no async, no IO, no clock. The same inputs
///   always give the same numbers, and the unit tests can pin them.
pub fn recompute(equity: &[EquityPoint], trades: &[TradeRow]) -> BacktestMetrics {
    let total_return = match (equity.first(), equity.last()) {
        (Some(first), Some(last)) if first.equity > 0.0 => last.equity / first.equity - 1.0,
        _ => 0.0,
    };

    let max_drawdown = drawdown(equity);

    // The daily returns — the basis of the annualised Sharpe.
    // ★ 走 daily_returns() —— **同一份实现**（§7.2 的同款纪律：
    //   同一口径不许写两遍，两边各算一次必然对不上）。
    let returns = daily_returns(equity);

    let annualized = if returns.is_empty() || total_return <= -1.0 {
        0.0
    } else {
        let periods = returns.len() as f64;
        (1.0 + total_return).powf(TRADING_DAYS_PER_YEAR / periods) - 1.0
    };

    let sharpe = sharpe(&returns);
    let (win_rate, trade_count, avg_holding_days) = trade_stats(trades);
    // ★ 蒙卡回撤的两个分位（§11.3 的指标卡）—— **同一次抽样**：
    //   p50 与 p95 必须来自同一条自助样本，否则两个分位讲的不是
    //   同一次模拟。种子写死 ⇒ 可复现。
    let (mc_dd_p50, mc_dd_p95) = mc_drawdown_percentiles(&returns);

    BacktestMetrics {
        total_return,
        annualized,
        max_drawdown,
        sharpe,
        win_rate,
        trade_count,
        avg_holding_days,
        // The benchmark and the alpha need a benchmark series — the
        // caller fills them in when it has one (本期不做超额收益，§8.5）。
        benchmark_total_return: 0.0,
        alpha: 0.0,
        mc_dd_p50,
        mc_dd_p95,
    }
}

/// The maximum drawdown — the deepest peak-to-trough decline.
pub fn drawdown(equity: &[EquityPoint]) -> f64 {
    let mut peak = f64::NEG_INFINITY;
    let mut worst: f64 = 0.0;
    for point in equity {
        if point.equity > peak {
            peak = point.equity;
        }
        if peak > 0.0 {
            let decline = 1.0 - point.equity / peak;
            if decline > worst {
                worst = decline;
            }
        }
    }
    worst.max(0.0)
}

/// The **annualised** Sharpe ratio of the daily returns.
pub fn sharpe(returns: &[f64]) -> f64 {
    if returns.len() < 2 {
        return 0.0;
    }
    let n = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / n;
    let variance = returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1.0);
    if variance <= 0.0 {
        return 0.0;
    }
    mean / variance.sqrt() * TRADING_DAYS_PER_YEAR.sqrt()
}

/// The daily returns of an equity curve —— Sharpe / Sortino 的输入。
///
/// ★ 口径写死：r_t = equity_t / equity_{t-1} − 1，**跳过**净值 ≤ 0
///   的那一步（净值归零后再算收益是无意义的）。与 recompute 里那段
///   内联逻辑是**同一份** —— 抽出来是为了让参数优化（§8.10）能复用，
///   **不留第二份实现**。
pub fn daily_returns(equity: &[EquityPoint]) -> Vec<f64> {
    let mut returns: Vec<f64> = Vec::with_capacity(equity.len().saturating_sub(1));
    for pair in equity.windows(2) {
        let previous = pair[0].equity;
        if previous > 0.0 {
            returns.push(pair[1].equity / previous - 1.0);
        }
    }
    returns
}

/// The annualised **Sortino** ratio —— 超额收益 / 下行波动。
///
/// ★ 口径写死（§8.5 的纪律：口径不许依赖库的默认值）：
///   - 下行偏差只取**负**收益（min(r, 0)）的均方根；
///   - 分母为 0（没有负收益）时返回 0 —— 那不是「无穷大」，而是
///     「这个口径算不出来」；
///   - 年化因子与 Sharpe **同一个** 252。
pub fn sortino(returns: &[f64]) -> f64 {
    if returns.len() < 2 {
        return 0.0;
    }
    let n = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / n;
    let downside: Vec<f64> = returns.iter().map(|r| r.min(0.0)).collect();
    let variance = downside.iter().map(|r| r * r).sum::<f64>() / n;
    if variance <= 0.0 {
        return 0.0;
    }
    mean / variance.sqrt() * TRADING_DAYS_PER_YEAR.sqrt()
}

/// The **Calmar** ratio —— 年化收益 / 最大回撤。
///
/// ★ 回撤为 0 时返回 0（不是无穷大）：「没有回撤」在样本太短时更
///   可能意味着「样本不够」，而不是「策略完美」。
pub fn calmar(annualized: f64, max_drawdown: f64) -> f64 {
    if max_drawdown <= 0.0 {
        return 0.0;
    }
    annualized / max_drawdown
}

/// The number of the Monte-Carlo paths of mc_drawdown_p95.
pub const MC_PATHS: usize = 2_000;

/// The **fixed** seed of the Monte-Carlo bootstrap —— 写死，不许随机。
///
/// ★ 回测结果要能复现（§8.2 的 lock_hash 覆盖整个 spec），所以
///   蒙特卡洛的随机数**必须**来自固定的种子 —— 否则同一个 spec 两次
///   跑出两个 mc_dd_p95，证据链就废了。
pub const MC_SEED: u64 = 0x5DEECE66D;

/// The p95 of the Monte-Carlo maximum drawdown —— 自助法。
///
/// ★ 口径写死：把日收益序列**有放回**重采样 MC_PATHS 条路径，
///   每条路径算一个最大回撤，取其 **p95**。种子固定（MC_SEED）⇒
///   可复现。路径数固定 ⇒ 结果只依赖输入。
///
/// ★ p50 与 p95 来自**同一次抽样**（`mc_drawdown_percentiles`）——
///   分开抽样会让两个分位互相不对应。
pub fn mc_drawdown_p95(returns: &[f64]) -> f64 {
    mc_drawdown_percentiles(returns).1
}

/// The p50 and the p95 of the Monte-Carlo maximum drawdown —— 自助法。
///
/// ★ **一次抽样，两个分位**：两个分位必须来自同一条自助样本，否则
///   「中位数回撤」与「p95 回撤」讲的不是同一次模拟。
/// ★ 分位用**最近秩**（不插值）⇒ 结果总是抽样出来的某一个值。
pub fn mc_drawdown_percentiles(returns: &[f64]) -> (f64, f64) {
    if returns.len() < 2 {
        return (0.0, 0.0);
    }
    let mut drawdowns = monte_carlo_drawdowns(returns);
    drawdowns.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    (
        nearest_rank(&drawdowns, 0.50),
        nearest_rank(&drawdowns, 0.95),
    )
}

/// The sampled maximum drawdowns of every bootstrap path — **sorted**.
fn monte_carlo_drawdowns(returns: &[f64]) -> Vec<f64> {
    let n = returns.len();
    let mut rng = McRng::new(MC_SEED);
    let mut drawdowns: Vec<f64> = Vec::with_capacity(MC_PATHS);
    for _ in 0..MC_PATHS {
        let mut equity = 1.0_f64;
        let mut peak = 1.0_f64;
        let mut worst = 0.0_f64;
        for _ in 0..n {
            let index = (rng.next_u64() % n as u64) as usize;
            equity *= 1.0 + returns[index];
            if equity > peak {
                peak = equity;
            }
            if peak > 0.0 {
                let decline = 1.0 - equity / peak;
                if decline > worst {
                    worst = decline;
                }
            }
        }
        drawdowns.push(worst);
    }
    drawdowns
}

/// The nearest-rank percentile of a **sorted** sample — no interpolation.
fn nearest_rank(sorted: &[f64], quantile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((sorted.len() as f64) * quantile).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

/// A tiny deterministic PRNG (xorshift64*) —— 蒙特卡洛自助法专用。
///
/// ★ **不用** rand crate：这里要的是一个**写死的、可复现**的数
///   列，把它藏在依赖树里反而更难审计（§8.5 的纪律：口径写死）。
pub struct McRng {
    state: u64,
}

impl McRng {
    /// Seed the generator — a zero state would be a fixed point.
    pub fn new(seed: u64) -> Self {
        Self { state: seed.max(1) }
    }

    /// The next 64 bits.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// The trade statistics — the win rate, the count and the holding period.
fn trade_stats(trades: &[TradeRow]) -> (f64, u32, f64) {
    // ★ 口径只有这一处（`round_trips`）—— 胜率、笔数、持仓天数、
    //   分标的与因子归因全都从同一份配对出发（§8.5 的纪律：同一口径
    //   不许写两遍，两边各算一次必然对不上）。
    let trips = round_trips(trades);
    let closed = trips.len() as u32;
    let wins = trips.iter().filter(|trip| trip.win).count() as u32;
    let win_rate = if closed == 0 {
        0.0
    } else {
        wins as f64 / closed as f64
    };
    let avg_holding_days = if trips.is_empty() {
        0.0
    } else {
        trips
            .iter()
            .map(|trip| trip.holding_days as f64)
            .sum::<f64>()
            / trips.len() as f64
    };
    (win_rate, closed, avg_holding_days)
}

/// One closed round trip —— a buy paired with the sell that closed it.
///
/// ★ 这不是新口径：它就是胜率那套配对，**提出来共享**了 —— 报告里的
///   胜率、持仓天数、分标的、因子归因全部从这一份配对出发。
#[derive(Debug, Clone, PartialEq)]
pub struct RoundTrip {
    /// The instrument.
    pub code: String,
    /// The fill date of the entry order.
    pub entry_ts: NaiveDate,
    /// The fill date of the exit order.
    pub exit_ts: NaiveDate,
    pub entry_price: f64,
    pub exit_price: f64,
    /// The realised P&L (net of commission) — 0.0 when the engine gave none.
    pub pnl: f64,
    /// The win rule —— **the same** as the reported `win_rate`:
    /// the exit price is above the entry price.
    pub win: bool,
    /// The holding period in days.
    pub holding_days: i64,
}

/// Pair the buys with the sells per instrument.
///
/// ★ 口径（**不许改** —— 它决定了报告里的胜率与交易笔数）：每只票只
///   留**最近一笔**未平仓的买入（后来的买入覆盖前面的），卖出时与它
///   配对；配不上的卖出（期初就有的仓位）**不计入**。
/// ★ 胜亏的判据是**价格**（出场价 > 入场价）—— 与报告里的 `win_rate`
///   同一条规则；因子归因的「盈利单 / 亏损单」也用它，两边对得上。
pub fn round_trips(trades: &[TradeRow]) -> Vec<RoundTrip> {
    let mut open: BTreeMap<&str, (f64, i64, NaiveDate)> = BTreeMap::new();
    let mut out: Vec<RoundTrip> = Vec::new();
    for trade in trades {
        match trade.side {
            TradeSide::Buy => {
                open.insert(
                    trade.code.as_str(),
                    (trade.price, day_number(trade.ts), trade.ts),
                );
            }
            TradeSide::Sell => {
                if let Some((entry_price, entry_day, entry_ts)) = open.remove(trade.code.as_str()) {
                    out.push(RoundTrip {
                        code: trade.code.clone(),
                        entry_ts,
                        exit_ts: trade.ts,
                        entry_price,
                        exit_price: trade.price,
                        pnl: trade.pnl,
                        win: trade.price > entry_price,
                        holding_days: day_number(trade.ts) - entry_day,
                    });
                }
            }
        }
    }
    out
}

/// The per-instrument breakdown of the closed trades.
///
/// ★ 口径与报告的胜率**同源**（`round_trips`）：笔数、胜率、持仓天数
///   都来自同一份配对；盈亏是引擎给的**净盈亏**（落在卖出行上）。
pub fn by_symbol(trades: &[TradeRow]) -> Vec<SymbolSummary> {
    let mut acc: BTreeMap<String, (u32, u32, f64, i64)> = BTreeMap::new();
    for trip in round_trips(trades) {
        let entry = acc.entry(trip.code.clone()).or_insert((0, 0, 0.0, 0));
        entry.0 += 1;
        if trip.win {
            entry.1 += 1;
        }
        entry.2 += trip.pnl;
        entry.3 += trip.holding_days;
    }
    acc.into_iter()
        .map(|(code, (trades, wins, pnl, days))| SymbolSummary {
            code,
            trades,
            wins,
            win_rate: if trades == 0 {
                0.0
            } else {
                wins as f64 / trades as f64
            },
            pnl,
            avg_holding_days: if trades == 0 {
                0.0
            } else {
                days as f64 / trades as f64
            },
        })
        .collect()
}

/// A date as a day number — the unit the holding period is measured in.
fn day_number(date: chrono::NaiveDate) -> i64 {
    date.signed_duration_since(chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
        .num_days()
}

/// The monthly returns —— `year -> month -> return`（小数）。
///
/// ★ 口径：每月**最后一个**权益点 ÷ 上月最后一个权益点 − 1；首月用
///   初始资金做基准。停牌日不出点 → 那个月自然取到它**最后有行情的
///   那天**（**不补 0** —— 补 0 就是把「没行情」说成「没赚钱」）。
///
/// ★ 这就是前端「月度收益热力」的数据源（§11.1）。
pub fn monthly_returns(
    equity: &[EquityPoint],
    initial_capital: f64,
) -> BTreeMap<String, BTreeMap<String, f64>> {
    // The last equity point of every month — the equity is ascending.
    let mut month_end: BTreeMap<(i32, u32), f64> = BTreeMap::new();
    for point in equity {
        month_end.insert((point.ts.year(), point.ts.month()), point.equity);
    }

    let mut out: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    let mut previous = initial_capital;
    for ((year, month), value) in month_end {
        if previous > 0.0 && value > 0.0 {
            let ret = value / previous - 1.0;
            out.entry(year.to_string())
                .or_default()
                .insert(month.to_string(), ret);
        }
        previous = value;
    }
    out
}

/// The holding-day buckets of the closed positions.
///
/// ★ 配对用 **FIFO**（先买先卖）：同一只票可能有多笔买入与卖出，
///   「最近一笔买 ↔ 最近一笔卖」的配对法会把持仓天数算错。
/// ★ 未平仓的持仓**不计入**（我们没有期末平仓成交，§18.18 的
///   terminal_settlement 口径）。
pub fn holding_days(trades: &[TradeRow]) -> std::collections::HashMap<String, u32> {
    let mut open: BTreeMap<String, Vec<NaiveDate>> = BTreeMap::new();
    let mut buckets: std::collections::HashMap<String, u32> = std::collections::HashMap::new();

    let mut rows: Vec<&TradeRow> = trades.iter().collect();
    // The buys come before the sells of the same day (T+1 says you cannot
    // sell what you bought the same day — the order only makes the pairing
    // deterministic).
    rows.sort_by_key(|row| (row.ts, row.side == TradeSide::Sell));

    for row in rows {
        match row.side {
            TradeSide::Buy => {
                open.entry(row.code.clone()).or_default().push(row.ts);
            }
            TradeSide::Sell => {
                let Some(queue) = open.get_mut(&row.code) else {
                    continue;
                };
                let Some(buy_ts) = queue.first().copied() else {
                    continue;
                };
                queue.remove(0);
                let days = (row.ts - buy_ts).num_days().max(0);
                *buckets.entry(bucket_of(days)).or_insert(0) += 1;
            }
        }
    }
    buckets
}

/// The holding-day bucket of one position.
fn bucket_of(days: i64) -> String {
    match days {
        d if d <= 5 => "1-5".to_string(),
        d if d <= 10 => "6-10".to_string(),
        d if d <= 20 => "11-20".to_string(),
        d if d <= 60 => "21-60".to_string(),
        d if d <= 120 => "61-120".to_string(),
        _ => "120+".to_string(),
    }
}

/// The industry exposure —— the fraction of the **holding time** each
/// industry took.
///
/// ★ 口径：按持仓**天数**加权（不是按笔数）—— 一只票持有 60 天与
///   持有 2 天对组合的风险贡献完全不同，按笔数算会把两者看成一样。
/// ★ 板块取自 `instrument_profile.board`（申万一级行业 SW1）。
///   查不到板块的标的归到「未知」—— **不丢弃**（丢弃会让占比加起来
///   不到 100%，看起来像还有别的行业）。
pub fn by_industry(
    trades: &[TradeRow],
    boards: &std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, f64> {
    let mut days: BTreeMap<String, i64> = BTreeMap::new();
    let mut open: BTreeMap<String, Vec<NaiveDate>> = BTreeMap::new();

    let mut rows: Vec<&TradeRow> = trades.iter().collect();
    rows.sort_by_key(|row| (row.ts, row.side == TradeSide::Sell));
    for row in rows {
        match row.side {
            TradeSide::Buy => {
                open.entry(row.code.clone()).or_default().push(row.ts);
            }
            TradeSide::Sell => {
                let Some(queue) = open.get_mut(&row.code) else {
                    continue;
                };
                let Some(buy_ts) = queue.first().copied() else {
                    continue;
                };
                queue.remove(0);
                let held = (row.ts - buy_ts).num_days().max(0);
                let board = boards
                    .get(&row.code)
                    .cloned()
                    .unwrap_or_else(|| UNKNOWN_BOARD.to_string());
                *days.entry(board).or_insert(0) += held;
            }
        }
    }

    let total: i64 = days.values().sum();
    let mut out: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    if total <= 0 {
        return out;
    }
    for (board, held) in days {
        out.insert(board, held as f64 / total as f64);
    }
    out
}

/// The bucket of the instruments whose industry is unknown.
const UNKNOWN_BOARD: &str = "未知";

/// Compare the Rust-side metrics with the engine's own.
///
/// ★ The engine's units are converted **here** — measured, not guessed:
///   `total_return_pct` is a percentage, `max_drawdown` is a fraction.
///
/// ★ Only the metrics whose **definitions match** are compared: the
///   annualisation differs by construction (the engine annualises the
///   daily-return series, we annualise the endpoints), so a mismatch there
///   would be a false alarm. The ones we do not compare are returned in
///   `skipped` so the caller can say so out loud.
pub fn cross_check(
    rust: &BacktestMetrics,
    engine: &BTreeMap<String, Option<f64>>,
    tolerance: f64,
) -> (Vec<MetricMismatch>, Vec<String>) {
    let mut mismatches = Vec::new();
    let mut skipped = Vec::new();

    let mut compare = |name: &str, ours: f64, theirs: Option<f64>| match theirs {
        Some(value) => {
            let diff = (ours - value).abs();
            if diff > tolerance {
                mismatches.push(MetricMismatch {
                    name: name.to_string(),
                    rust: ours,
                    engine: value,
                    diff,
                });
            }
        }
        None => skipped.push(name.to_string()),
    };

    // `total_return_pct` is a **percentage** on the engine's side.
    compare(
        "total_return",
        rust.total_return,
        engine
            .get("total_return_pct")
            .copied()
            .flatten()
            .map(|v| v / 100.0),
    );
    // `max_drawdown` is a **fraction** on both sides.
    compare(
        "max_drawdown",
        rust.max_drawdown,
        engine.get("max_drawdown").copied().flatten(),
    );
    // The win rate is a fraction on both sides — but the engine counts
    // only the **closed** trades, and so do we.
    compare(
        "win_rate",
        rust.win_rate,
        engine.get("win_rate").copied().flatten(),
    );
    // The trade count — the engine's is a float in its metrics table.
    compare(
        "trade_count",
        rust.trade_count as f64,
        engine.get("closed_trade_count").copied().flatten(),
    );

    // The annualisation and the Sharpe differ by construction — the engine
    // annualises the daily-return series, we annualise the endpoints.
    for name in ["annualized", "sharpe", "avg_holding_days"] {
        if engine.contains_key(name) {
            skipped.push(name.to_string());
        }
    }

    (mismatches, skipped)
}

// ── M7：目标函数的口径（方案 §8.10）──

#[test]
fn the_daily_returns_skip_the_non_positive_equity() {
    let points = vec![
        EquityPoint {
            ts: chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            equity: 100.0,
            benchmark: 0.0,
        },
        EquityPoint {
            ts: chrono::NaiveDate::from_ymd_opt(2024, 1, 2).unwrap(),
            equity: 110.0,
            benchmark: 0.0,
        },
        EquityPoint {
            ts: chrono::NaiveDate::from_ymd_opt(2024, 1, 3).unwrap(),
            equity: 0.0,
            benchmark: 0.0,
        },
        EquityPoint {
            ts: chrono::NaiveDate::from_ymd_opt(2024, 1, 4).unwrap(),
            equity: 120.0,
            benchmark: 0.0,
        },
    ];
    let returns = daily_returns(&points);
    assert_eq!(returns.len(), 2);
    assert!((returns[0] - 0.1).abs() < 1e-12);
    // 净值归零是**真的亏光** —— 那一步是 −100%，**不能**跳过
    // （跳过了就把一次爆仓从收益序列里抹掉了）。
    assert!((returns[1] + 1.0).abs() < 1e-12);
    // 而「从 0 涨回 120」那一步**不算收益** —— 分母是 0，算出来
    // 没有意义（§8.5 的口径：净值 ≤ 0 的那一步跳过）。
}

#[test]
fn the_sortino_is_zero_when_there_is_no_downside() {
    // 没有负收益 → 下行偏差为 0 → 口径**算不出来**，返回 0 而不是无穷大。
    assert_eq!(sortino(&[0.01, 0.02, 0.03]), 0.0);
    assert_eq!(sortino(&[]), 0.0);
}

#[test]
fn the_sortino_punishes_the_downside() {
    // 两组都有下行 —— 这样才能比「下行惩罚」的力度。
    // （没有下行的那一组返回 0 = 「这个口径算不出来」，不是「极好」。）
    let steady = sortino(&[-0.01, 0.02, 0.02, 0.02]);
    let risky = sortino(&[-0.05, 0.02, 0.03, 0.01]);
    assert!(risky < steady, "the downside must be punished");
}

#[test]
fn the_calmar_is_zero_without_a_drawdown() {
    assert_eq!(calmar(0.2, 0.0), 0.0);
    assert!((calmar(0.2, 0.1) - 2.0).abs() < 1e-12);
}

#[test]
fn the_monte_carlo_drawdown_is_reproducible() {
    // ★ 种子写死 ⇒ 同一个输入两次跑出同一个数（§8.2 的可复现要求）。
    let returns: Vec<f64> = (0..50)
        .map(|i| if i % 3 == 0 { -0.02 } else { 0.01 })
        .collect();
    let first = mc_drawdown_p95(&returns);
    let second = mc_drawdown_p95(&returns);
    assert_eq!(first, second);
    assert!((0.0..=1.0).contains(&first), "{first}");
    assert_eq!(mc_drawdown_p95(&[]), 0.0);
}

#[test]
fn the_monte_carlo_drawdown_grows_with_the_volatility() {
    let calm: Vec<f64> = (0..50).map(|_| 0.001).collect();
    let wild: Vec<f64> = (0..50)
        .map(|i| if i % 2 == 0 { -0.05 } else { 0.05 })
        .collect();
    assert!(mc_drawdown_p95(&wild) > mc_drawdown_p95(&calm));
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::collections::HashMap;

    /// One date — the helper of the report-shape tests.
    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn equity(values: &[f64]) -> Vec<EquityPoint> {
        values
            .iter()
            .enumerate()
            .map(|(i, v)| EquityPoint {
                ts: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(i as i64),
                equity: *v,
                benchmark: 0.0,
            })
            .collect()
    }

    #[test]
    fn the_total_return_is_the_endpoint_ratio() {
        let curve = equity(&[100.0, 110.0, 120.0]);
        let metrics = recompute(&curve, &[]);
        assert!((metrics.total_return - 0.2).abs() < 1e-12);
    }

    #[test]
    fn the_drawdown_is_the_deepest_peak_to_trough_decline() {
        // 100 -> 120 -> 60 -> 90: the trough is 50% below the peak.
        let curve = equity(&[100.0, 120.0, 60.0, 90.0]);
        assert!((drawdown(&curve) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn a_monotonic_curve_has_no_drawdown() {
        let curve = equity(&[100.0, 101.0, 102.0]);
        assert_eq!(drawdown(&curve), 0.0);
    }

    #[test]
    fn the_annualisation_uses_252_trading_days() {
        // +1% a day for 252 days -> (1.01)^252 - 1.
        let curve: Vec<EquityPoint> = (0..253)
            .map(|i| EquityPoint {
                ts: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(i as i64),
                equity: 100.0 * 1.01f64.powi(i),
                benchmark: 0.0,
            })
            .collect();
        let metrics = recompute(&curve, &[]);
        let expected = 1.01f64.powf(252.0) - 1.0;
        assert!(
            (metrics.annualized - expected).abs() < 1e-9,
            "got {} want {expected}",
            metrics.annualized
        );
    }

    #[test]
    fn a_zero_mean_gives_a_zero_sharpe() {
        // Exactly symmetric returns -> the mean is 0 -> the Sharpe is 0.
        // 101 * 0.99 = 99.99 — the second return is exactly -1%.
        let curve = equity(&[100.0, 101.0, 99.99]);
        let metrics = recompute(&curve, &[]);
        assert!(metrics.sharpe.abs() < 1e-9);
    }

    #[test]
    fn the_sharpe_carries_the_annualisation_factor() {
        // The daily Sharpe times sqrt(252) — the annualisation factor is
        // pinned here, so a change of the trading-days constant shows up.
        let curve = equity(&[100.0, 102.0, 101.0, 103.0]);
        let metrics = recompute(&curve, &[]);
        let returns = [0.02_f64, 101.0 / 102.0 - 1.0, 103.0 / 101.0 - 1.0];
        let n = returns.len() as f64;
        let mean = returns.iter().sum::<f64>() / n;
        let variance = returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1.0);
        let expected = mean / variance.sqrt() * TRADING_DAYS_PER_YEAR.sqrt();
        assert!(
            (metrics.sharpe - expected).abs() < 1e-12,
            "夏普 = 日均值/日标准差 × √252: got {} want {expected}",
            metrics.sharpe
        );
        assert!(
            (TRADING_DAYS_PER_YEAR.sqrt() - 15.874_507_866_387_544).abs() < 1e-9,
            "年化因子是 √252"
        );
    }

    #[test]
    fn a_curve_without_dispersion_has_no_sharpe() {
        // Every day the same return -> the standard deviation is 0 -> the
        // ratio is undefined, so the metric is 0 (not NaN, not infinity).
        let curve = equity(&[100.0, 101.0, 102.01]);
        let metrics = recompute(&curve, &[]);
        assert_eq!(metrics.sharpe, 0.0);
    }

    #[test]
    fn the_trade_stats_pair_the_buys_with_the_next_sell() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let trades = vec![
            TradeRow {
                ts: day,
                code: "A".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: day + chrono::Duration::days(3),
                code: "A".into(),
                side: TradeSide::Sell,
                price: 12.0,
                qty: 100,
                pnl: 200.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
        ];
        let metrics = recompute(&equity(&[100.0, 100.0]), &trades);
        assert_eq!(metrics.trade_count, 1);
        assert_eq!(metrics.win_rate, 1.0);
        // Three calendar days between the buy and the sell.
        assert!((metrics.avg_holding_days - 3.0).abs() < 1e-6);
    }

    #[test]
    fn the_round_trips_are_the_pairing_the_win_rate_uses() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let trades = vec![
            TradeRow {
                ts: day,
                code: "A".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: day + chrono::Duration::days(3),
                code: "A".into(),
                side: TradeSide::Sell,
                price: 12.0,
                qty: 100,
                pnl: 200.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: day + chrono::Duration::days(5),
                code: "B".into(),
                side: TradeSide::Buy,
                price: 20.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: day + chrono::Duration::days(6),
                code: "B".into(),
                side: TradeSide::Sell,
                price: 18.0,
                qty: 100,
                pnl: -200.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
        ];
        let trips = round_trips(&trades);
        assert_eq!(trips.len(), 2);
        assert!(trips[0].win, "A 赚了 → 盈利单");
        assert!(!trips[1].win, "B 亏了 → 亏损单");
        assert_eq!(trips[0].holding_days, 3);
        // ★ 归因的胜负与报告的胜率**同源** —— 同一份配对。
        let metrics = recompute(&equity(&[100.0, 100.0]), &trades);
        assert_eq!(metrics.trade_count as usize, trips.len());
        assert!((metrics.win_rate - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_sell_without_a_buy_is_not_a_closed_trade() {
        // 期初就有的仓位 —— 没有配对的买入 → 不计入（§8.5 的口径）。
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let trades = vec![TradeRow {
            ts: day,
            code: "A".into(),
            side: TradeSide::Sell,
            price: 12.0,
            qty: 100,
            pnl: 200.0,
            commission: 0.0,
            exit_reason: String::new(),
        }];
        assert!(round_trips(&trades).is_empty());
        assert!(by_symbol(&trades).is_empty());
    }

    #[test]
    fn the_by_symbol_breakdown_splits_the_closed_trades() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let buy = |code: &str, price: f64| TradeRow {
            ts: day,
            code: code.into(),
            side: TradeSide::Buy,
            price,
            qty: 100,
            pnl: 0.0,
            commission: 0.0,
            exit_reason: String::new(),
        };
        let sell = |code: &str, price: f64, pnl: f64| TradeRow {
            ts: day + chrono::Duration::days(2),
            code: code.into(),
            side: TradeSide::Sell,
            price,
            qty: 100,
            pnl,
            commission: 0.0,
            exit_reason: String::new(),
        };
        let trades = vec![
            buy("A", 10.0),
            sell("A", 12.0, 200.0),
            buy("B", 20.0),
            sell("B", 18.0, -200.0),
            buy("A", 10.0),
            sell("A", 11.0, 100.0),
        ];
        let summary = by_symbol(&trades);
        assert_eq!(summary.len(), 2);
        let a = summary.iter().find(|s| s.code == "A").unwrap();
        assert_eq!(a.trades, 2);
        assert_eq!(a.wins, 2);
        assert!((a.win_rate - 1.0).abs() < 1e-9);
        assert!((a.pnl - 300.0).abs() < 1e-9);
        assert!((a.avg_holding_days - 2.0).abs() < 1e-9);
        let b = summary.iter().find(|s| s.code == "B").unwrap();
        assert_eq!(b.trades, 1);
        assert_eq!(b.wins, 0);
        assert!((b.pnl + 200.0).abs() < 1e-9);
    }

    #[test]
    fn the_monte_carlo_percentiles_come_from_one_sampling() {
        let returns: Vec<f64> = (0..50)
            .map(|i| if i % 3 == 0 { -0.02 } else { 0.01 })
            .collect();
        let (p50, p95) = mc_drawdown_percentiles(&returns);
        assert!(p50 <= p95, "p50 must not exceed p95");
        // ★ p95 与旧的口径**逐位相同**（同一份样本、同一套最近秩）。
        assert!((p95 - mc_drawdown_p95(&returns)).abs() < 1e-12);
        // 种子写死 ⇒ 可复现。
        let (again50, again95) = mc_drawdown_percentiles(&returns);
        assert!((p50 - again50).abs() < 1e-12);
        assert!((p95 - again95).abs() < 1e-12);
        // 样本太短 ⇒ 算不出来（0），而不是给一个假的数。
        assert_eq!(mc_drawdown_percentiles(&[0.01]), (0.0, 0.0));
    }

    #[test]
    fn the_cross_check_converts_the_engine_percentage_to_a_fraction() {
        let rust = BacktestMetrics {
            total_return: 0.2,
            annualized: 0.0,
            max_drawdown: 0.1,
            sharpe: 0.0,
            win_rate: 0.5,
            trade_count: 4,
            avg_holding_days: 0.0,
            benchmark_total_return: 0.0,
            alpha: 0.0,
            mc_dd_p50: 0.0,
            mc_dd_p95: 0.0,
        };
        let engine = BTreeMap::from([
            ("total_return_pct".to_string(), Some(20.0)),
            ("max_drawdown".to_string(), Some(0.1)),
            ("win_rate".to_string(), Some(0.5)),
            ("closed_trade_count".to_string(), Some(4.0)),
        ]);
        let (mismatches, skipped) = cross_check(&rust, &engine, CROSS_CHECK_TOLERANCE);
        assert!(mismatches.is_empty(), "同样的数不该报差异: {mismatches:?}");
        assert!(skipped.is_empty());
    }

    #[test]
    fn the_cross_check_reports_a_real_difference() {
        let rust = BacktestMetrics {
            total_return: 0.2,
            annualized: 0.0,
            max_drawdown: 0.1,
            sharpe: 0.0,
            win_rate: 0.5,
            trade_count: 4,
            avg_holding_days: 0.0,
            benchmark_total_return: 0.0,
            alpha: 0.0,
            mc_dd_p50: 0.0,
            mc_dd_p95: 0.0,
        };
        let engine = BTreeMap::from([("total_return_pct".to_string(), Some(25.0))]);
        let (mismatches, _) = cross_check(&rust, &engine, CROSS_CHECK_TOLERANCE);
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].name, "total_return");
        assert!((mismatches[0].diff - 0.05).abs() < 1e-12);
    }

    #[test]
    fn the_monthly_returns_use_the_month_end_equity() {
        let equity = vec![
            EquityPoint {
                ts: d(2026, 1, 5),
                equity: 100.0,
                benchmark: 0.0,
            },
            EquityPoint {
                ts: d(2026, 1, 30),
                equity: 110.0,
                benchmark: 0.0,
            },
            EquityPoint {
                ts: d(2026, 2, 10),
                equity: 121.0,
                benchmark: 0.0,
            },
            EquityPoint {
                ts: d(2026, 2, 27),
                equity: 133.1,
                benchmark: 0.0,
            },
        ];
        let heatmap = monthly_returns(&equity, 100.0);
        // January: 110 / 100 − 1 = +10%
        assert!((heatmap["2026"]["1"] - 0.10).abs() < 1e-9);
        // February: 133.1 / 110 − 1 = +21%
        assert!((heatmap["2026"]["2"] - 0.21).abs() < 1e-9);
    }

    #[test]
    fn the_monthly_returns_cover_every_month() {
        let equity = vec![
            EquityPoint {
                ts: d(2025, 12, 31),
                equity: 100.0,
                benchmark: 0.0,
            },
            EquityPoint {
                ts: d(2026, 1, 30),
                equity: 90.0,
                benchmark: 0.0,
            },
            EquityPoint {
                ts: d(2026, 2, 27),
                equity: 95.0,
                benchmark: 0.0,
            },
        ];
        let heatmap = monthly_returns(&equity, 100.0);
        assert_eq!(heatmap.len(), 2);
        assert_eq!(heatmap["2025"].len(), 1);
        assert_eq!(heatmap["2026"].len(), 2);
        // A negative month keeps its sign — the heat map is red-up / green-down.
        assert!((heatmap["2026"]["1"] - (-0.10)).abs() < 1e-9);
        assert!((heatmap["2026"]["2"] - (95.0 / 90.0 - 1.0)).abs() < 1e-9);
    }

    #[test]
    fn the_holding_days_are_paired_fifo() {
        let trades = vec![
            TradeRow {
                ts: d(2026, 1, 5),
                code: "600519".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 20),
                code: "600519".into(),
                side: TradeSide::Sell,
                price: 11.0,
                qty: 100,
                pnl: 100.0,
                commission: 5.0,
                exit_reason: "Signal".into(),
            },
        ];
        let buckets = holding_days(&trades);
        // 15 days -> the "11-20" bucket.
        assert_eq!(buckets.get("11-20"), Some(&1));
        assert_eq!(buckets.get("1-5"), None);
    }

    #[test]
    fn the_holding_days_ignore_the_open_positions() {
        let trades = vec![TradeRow {
            ts: d(2026, 1, 5),
            code: "600519".into(),
            side: TradeSide::Buy,
            price: 10.0,
            qty: 100,
            pnl: 0.0,
            commission: 0.0,
            exit_reason: String::new(),
        }];
        assert!(holding_days(&trades).is_empty());
    }

    #[test]
    fn the_industry_exposure_is_weighted_by_the_holding_time() {
        let trades = vec![
            TradeRow {
                ts: d(2026, 1, 1),
                code: "A".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 11),
                code: "A".into(),
                side: TradeSide::Sell,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 1),
                code: "B".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 31),
                code: "B".into(),
                side: TradeSide::Sell,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
        ];
        let boards = HashMap::from([
            ("A".to_string(), "食品饮料".to_string()),
            ("B".to_string(), "银行".to_string()),
        ]);
        let exposure = by_industry(&trades, &boards);
        // 10 days vs 30 days -> a quarter / three quarters.
        assert!((exposure["食品饮料"] - 0.25).abs() < 1e-9);
        assert!((exposure["银行"] - 0.75).abs() < 1e-9);
    }

    #[test]
    fn an_instrument_without_a_board_is_not_dropped() {
        let trades = vec![
            TradeRow {
                ts: d(2026, 1, 1),
                code: "A".into(),
                side: TradeSide::Buy,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
            TradeRow {
                ts: d(2026, 1, 11),
                code: "A".into(),
                side: TradeSide::Sell,
                price: 10.0,
                qty: 100,
                pnl: 0.0,
                commission: 0.0,
                exit_reason: String::new(),
            },
        ];
        let exposure = by_industry(&trades, &HashMap::new());
        // ★ 查不到板块的归到「未知」—— **不丢弃**（丢弃会让占比加不到 100%）。
        assert_eq!(exposure.get("未知"), Some(&1.0));
    }
}
