//! 因子归因 —— 盈利单与亏损单的**入场信号日**因子均值对比（方案 §3.8 /
//! §11.3 的「因子归因」tab）。
//!
//! ★ **零额外计算**：数据来自**入场候选快照** —— 面板（`LongPanel`）
//!   里已经有每个 (symbol, date) 的因子列，归因只是把胜/亏两笔单在
//!   **入场信号日**的因子取值取出来求均值。策略**不得**重算因子
//!   （§7.2 第五条）—— 这里的因子值全部来自 Rust 侧物化好的列。
//!
//! ★ **入场信号日 ≠ 成交日**：AKQuant 的默认成交方式是 `NextOpen`
//!   （**下一根 bar 的开盘**），所以 D 日的候选在 **D+1** 才成交。
//!   归因必须取**信号日 D** 的因子值 —— 取成交日 D+1 的因子值等于
//!   偷看了一天的未来（那正是前视审计要抓的东西）。
//!
//! ★ **胜负的判据与报告里的胜率同源**（`metrics::round_trips`）：
//!   出场价 > 入场价即盈利单。两处各判一次必然对不上，所以只用一处。

use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::services::strategy::panel::LongPanel;

use super::engine::EngineSignal;
use super::metrics::RoundTrip;
use super::types::{FactorAttribution, FactorAttributionEntry};

/// Compute the factor attribution of one run.
///
/// * `panel` — the long panel: the factor columns materialised by the
///   Rust side (the strategy only reads them).
/// * `signals` — the daily candidate sets — they carry the **signal
///   date** and the names that were selected on it.
/// * `trips` — the closed round trips (the shared pairing).
/// * `factors` — the factors to attribute — the strategy's **scoring
///   table** (§3.8「策略评分引用了因子时」).
pub fn compute(
    panel: &LongPanel,
    signals: &[EngineSignal],
    trips: &[RoundTrip],
    factors: &[String],
) -> FactorAttribution {
    let mut out = FactorAttribution {
        wins: trips.iter().filter(|trip| trip.win).count() as u32,
        losses: trips.iter().filter(|trip| !trip.win).count() as u32,
        ..FactorAttribution::default()
    };

    if trips.is_empty() {
        out.skipped
            .push("no_closed_trades:回测没有平仓记录，因子归因无从谈起".to_string());
        return out;
    }
    if factors.is_empty() {
        out.skipped
            .push("no_scoring_factors:策略的评分表没有引用任何因子".to_string());
        return out;
    }

    // ── The entry signal day of every round trip ──
    //   The fill date → the signal date (the day before the fill) and the
    //   name must have been a candidate on it.
    let days = sorted_signal_days(signals);
    let mut entry_days: BTreeMap<(String, NaiveDate), ()> = BTreeMap::new();
    let mut unmapped = 0u32;
    for trip in trips {
        match signal_day_of(&days, &trip.code, trip.entry_ts) {
            Some(day) => {
                entry_days.insert((trip.code.clone(), day), ());
            }
            None => unmapped += 1,
        }
    }
    if unmapped > 0 {
        out.skipped.push(format!(
            "unmapped_entries:{unmapped} 笔买入找不到对应的入场信号日（成交日的前一交易日该票不在候选里）"
        ));
    }
    if entry_days.is_empty() {
        return out;
    }

    // ── The factor values of the entry days ──
    //   One pass over the panel: the rows are grouped by symbol, so the
    //   lookup is a map from (symbol, date) to the row index.
    let mut row_of: BTreeMap<(String, NaiveDate), usize> = BTreeMap::new();
    for (index, row) in panel.rows.iter().enumerate() {
        if entry_days.contains_key(&(row.symbol.clone(), row.date)) {
            row_of.insert((row.symbol.clone(), row.date), index);
        }
    }

    // ★ 只有**面板里真的有**的列才算因子 —— 面板没有的列一律不算，
    //   不许拿 0 顶替（0 会被读成「因子值是 0」而不是「没算出来」）。
    let wanted: Vec<String> = factors
        .iter()
        .filter(|factor| panel.columns.contains_key(*factor))
        .cloned()
        .collect();
    for factor in factors {
        if !panel.columns.contains_key(factor) {
            out.skipped.push(format!("factor_not_in_panel:{factor}"));
        }
    }

    let mut sums: BTreeMap<String, (f64, f64, u32, u32, u32)> = BTreeMap::new();
    for trip in trips {
        let Some(day) = signal_day_of(&days, &trip.code, trip.entry_ts) else {
            continue;
        };
        let Some(row) = row_of.get(&(trip.code.clone(), day)).copied() else {
            continue;
        };
        for factor in &wanted {
            let Some(series) = panel.columns.get(factor) else {
                continue;
            };
            let Some(value) = series.get(row).copied().flatten() else {
                continue;
            };
            let entry = sums.entry(factor.clone()).or_insert((0.0, 0.0, 0, 0, 0));
            entry.4 += 1;
            if trip.win {
                entry.0 += value;
                entry.2 += 1;
            } else {
                entry.1 += value;
                entry.3 += 1;
            }
        }
    }

    out.factors = wanted
        .into_iter()
        .map(|factor| {
            let (win_sum, loss_sum, wins, losses, samples) =
                sums.get(&factor).copied().unwrap_or((0.0, 0.0, 0, 0, 0));
            let win_mean = (wins > 0).then(|| win_sum / wins as f64);
            let loss_mean = (losses > 0).then(|| loss_sum / losses as f64);
            let delta = match (win_mean, loss_mean) {
                (Some(w), Some(l)) => Some(w - l),
                _ => None,
            };
            FactorAttributionEntry {
                factor,
                win_mean,
                loss_mean,
                delta,
                samples,
            }
        })
        .collect();
    out
}

/// The signal day of an entry that filled on `fill_date`.
///
/// ★ AKQuant 的默认成交是 `NextOpen`（下一根 bar 的开盘）—— 成交日
///   的**前一个交易日**才是产生这笔订单的信号日。
/// ★ 只有当该票在那天**确实在候选里**时才认 —— 否则说明我们猜错了
///   映射，宁可记进 `skipped` 也不猜（§18.16.8 的纪律：猜错的映射
///   会让归因看起来有结论，其实没有）。
fn signal_day_of(
    days: &[(NaiveDate, &BTreeMap<String, f64>)],
    code: &str,
    fill_date: NaiveDate,
) -> Option<NaiveDate> {
    // The last signal day **before** the fill day.
    let mut candidate: Option<NaiveDate> = None;
    for (day, scores) in days {
        if *day >= fill_date {
            break;
        }
        if scores.contains_key(code) {
            candidate = Some(*day);
        }
    }
    candidate
}

/// The signal days in ascending order —— the candidate matrix builds them
/// that way, but we do not rely on it.
fn sorted_signal_days(signals: &[EngineSignal]) -> Vec<(NaiveDate, &BTreeMap<String, f64>)> {
    let mut days: Vec<(NaiveDate, &BTreeMap<String, f64>)> = signals
        .iter()
        .filter_map(|signal| parse_date(&signal.date).map(|day| (day, &signal.scores)))
        .collect();
    days.sort_by_key(|(day, _)| *day);
    days
}

/// Parse a `YYYY-MM-DD` date.
fn parse_date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::panel::PanelRow;

    fn day(n: i32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, n as u32).unwrap()
    }

    /// 2 symbols × 3 dates (ordered by symbol, then date) with one factor.
    fn panel() -> LongPanel {
        let mut panel = LongPanel::default();
        for symbol in ["600000", "600001"] {
            for n in 1..=3 {
                panel.rows.push(PanelRow {
                    symbol: symbol.to_string(),
                    date: day(n),
                    bar_index: (n - 1) as usize,
                });
            }
        }
        // 600000: 1, 2, 3 · 600001: 10, 20, 30
        panel.columns.insert(
            "mom".to_string(),
            vec![
                Some(1.0),
                Some(2.0),
                Some(3.0),
                Some(10.0),
                Some(20.0),
                Some(30.0),
            ],
        );
        panel
    }

    fn signal(date: &str, codes: &[&str]) -> EngineSignal {
        EngineSignal {
            date: date.to_string(),
            scores: codes.iter().map(|code| (code.to_string(), 1.0)).collect(),
            exits: Vec::new(),
        }
    }

    #[test]
    fn the_attribution_compares_the_entry_day_of_the_winners_and_the_losers() {
        // The winner entered on 2024-01-01 (mom = 1.0),
        // the loser on 2024-01-02 (mom = 20.0).
        let trips = vec![
            RoundTrip {
                code: "600000".to_string(),
                entry_ts: day(2),
                exit_ts: day(3),
                entry_price: 10.0,
                exit_price: 12.0,
                pnl: 2.0,
                win: true,
                holding_days: 1,
            },
            RoundTrip {
                code: "600001".to_string(),
                entry_ts: day(3),
                exit_ts: day(3),
                entry_price: 10.0,
                exit_price: 9.0,
                pnl: -1.0,
                win: false,
                holding_days: 0,
            },
        ];
        let signals = vec![
            signal("2024-01-01", &["600000", "600001"]),
            signal("2024-01-02", &["600000", "600001"]),
        ];
        let out = compute(&panel(), &signals, &trips, &["mom".to_string()]);
        assert_eq!(out.wins, 1);
        assert_eq!(out.losses, 1);
        let row = &out.factors[0];
        assert_eq!(row.factor, "mom");
        // The winner entered on 01-01 → mom = 1.0.
        assert_eq!(row.win_mean, Some(1.0));
        // The loser entered on 01-02 → mom = 20.0.
        assert_eq!(row.loss_mean, Some(20.0));
        assert_eq!(row.delta, Some(-19.0));
        assert_eq!(row.samples, 2);
    }

    #[test]
    fn the_entry_day_is_the_signal_day_not_the_fill_day() {
        // The fill happened on 01-03; the signal was on 01-02 → the factor
        // value is the one of 01-02 (2.0), **not** the one of 01-03 (3.0).
        let trips = vec![RoundTrip {
            code: "600000".to_string(),
            entry_ts: day(3),
            exit_ts: day(3),
            entry_price: 10.0,
            exit_price: 11.0,
            pnl: 1.0,
            win: true,
            holding_days: 0,
        }];
        let signals = vec![signal("2024-01-02", &["600000"])];
        let out = compute(&panel(), &signals, &trips, &["mom".to_string()]);
        assert_eq!(out.factors[0].win_mean, Some(2.0));
    }

    #[test]
    fn a_buy_that_was_not_a_candidate_is_not_attributed() {
        // 600001 was never a candidate → no entry day → no attribution.
        let trips = vec![RoundTrip {
            code: "600001".to_string(),
            entry_ts: day(2),
            exit_ts: day(3),
            entry_price: 10.0,
            exit_price: 11.0,
            pnl: 1.0,
            win: true,
            holding_days: 1,
        }];
        let signals = vec![signal("2024-01-01", &["600000"])];
        let out = compute(&panel(), &signals, &trips, &["mom".to_string()]);
        assert!(out.factors.is_empty());
        assert!(out
            .skipped
            .iter()
            .any(|s| s.starts_with("unmapped_entries")));
    }

    #[test]
    fn a_factor_that_is_not_in_the_panel_is_reported_not_zeroed() {
        let trips = vec![RoundTrip {
            code: "600000".to_string(),
            entry_ts: day(2),
            exit_ts: day(3),
            entry_price: 10.0,
            exit_price: 11.0,
            pnl: 1.0,
            win: true,
            holding_days: 1,
        }];
        let signals = vec![signal("2024-01-01", &["600000"])];
        let out = compute(&panel(), &signals, &trips, &["nope".to_string()]);
        assert!(out.factors.is_empty());
        assert!(out.skipped.iter().any(|s| s == "factor_not_in_panel:nope"));
    }

    #[test]
    fn no_trades_means_no_attribution() {
        let out = compute(&panel(), &[], &[], &["mom".to_string()]);
        assert!(out.factors.is_empty());
        assert!(out
            .skipped
            .iter()
            .any(|s| s.starts_with("no_closed_trades")));
    }
}
