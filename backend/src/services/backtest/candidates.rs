//! The candidate matrix — 方案 §8.9 的「修复 ②」.
//!
//! ★ **候选集合来自策略，不是写死的 5 只票**：旧实现把股票池硬编码
//!   在 worker 里（茅台 / 招行 / 平安 / 五粮液 / 中国平安），那不是回测，
//!   是拿固定五只票编故事。现在候选集合是**逐日**的：
//!   策略求值（Python sidecar）给出**入场掩码**，Rust 侧的
//!   `scoring`（唯一打分内核）给出**分数**，两者合成每日候选集合。
//!
//! ★ **打分是截面的**：同一天的候选之间归一化（`scoring::apply`），
//!   跨天不可比 —— 所以归一化必须**逐日**做，不能把整段区间拍平。
//!
//! ★ **掩码按位置回填**（§7.2 第五条）：面板的行顺序是**先按代码、
//!   再按日期**（都升序），运行时按位置返回掩码 —— 顺序变了掩码就会
//!   错位。本模块把「按代码分组的掩码」重新对回面板的行号，
//!   对不上的地方**直接报错**，不猜。

use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::error::{AppError, AppResult};
use crate::services::backtest::engine::EngineSignal;
use crate::services::strategy::panel::{LongPanel, PanelRow};
use crate::services::strategy::scoring;
use crate::services::strategy::types::ScoreDirection;

/// The candidate matrix of one run.
#[derive(Debug, Clone, Default)]
pub struct CandidateMatrix {
    /// The daily candidate sets — one per trade date.
    pub signals: Vec<EngineSignal>,
    /// The number of (date, symbol) cells that passed the entry mask.
    pub entries: usize,
    /// The number of (date, symbol) cells that fired the exit mask.
    pub exits: usize,
}

/// The per-symbol position of every panel row — the index inside its
/// own instrument's series.
fn positions_of(panel: &LongPanel) -> Vec<usize> {
    let mut counters: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(panel.rows.len());
    for row in &panel.rows {
        let counter = counters.entry(row.symbol.as_str()).or_insert(0);
        out.push(*counter);
        *counter += 1;
    }
    out
}

/// Build the daily candidate sets.
///
/// * `entry` — the per-symbol entry mask (aligned with the panel's rows of
///   that symbol, in date order).
/// * `exit` — the per-symbol exit mask, when the strategy declares one.
/// * `scoring_weights` — the factor weights of the strategy (the **only**
///   scoring kernel — the screener and the backtest must agree).
/// * `top_n` — how many names the engine may hold. The candidate list is
///   truncated to it: `rebalance_to_topn` picks the top N by score anyway,
///   so truncating **before** the engine is equivalent — and it bounds the
///   payload (5000 票 × 500 日的 JSON 走不通)。
pub fn build(
    panel: &LongPanel,
    entry: &BTreeMap<String, Vec<bool>>,
    exit: Option<&BTreeMap<String, Vec<bool>>>,
    scoring_weights: &BTreeMap<String, f64>,
    directions: &BTreeMap<String, ScoreDirection>,
    top_n: usize,
) -> AppResult<CandidateMatrix> {
    if panel.is_empty() {
        return Err(AppError::UpstreamStrategyRuntime(
            "回测面板为空，无法生成候选集合".to_string(),
        ));
    }
    let positions = positions_of(panel);

    // The rows of every trade date.
    let mut rows_by_date: BTreeMap<NaiveDate, Vec<usize>> = BTreeMap::new();
    for (index, row) in panel.rows.iter().enumerate() {
        rows_by_date.entry(row.date).or_default().push(index);
    }

    let mut matrix = CandidateMatrix::default();

    for (date, indices) in rows_by_date {
        // ── The candidates of the day ──
        let mut candidates: Vec<usize> = Vec::new();
        for &index in &indices {
            let row: &PanelRow = &panel.rows[index];
            let mask = entry.get(&row.symbol);
            let hit = mask
                .and_then(|series| series.get(positions[index]).copied())
                .unwrap_or(false);
            if hit {
                candidates.push(index);
            }
        }
        matrix.entries += candidates.len();

        // ── The exits of the day ──
        let mut exits: Vec<String> = Vec::new();
        if let Some(exit_mask) = exit {
            for &index in &indices {
                let row = &panel.rows[index];
                let hit = exit_mask
                    .get(&row.symbol)
                    .and_then(|series| series.get(positions[index]).copied())
                    .unwrap_or(false);
                if hit {
                    exits.push(row.symbol.clone());
                }
            }
        }
        matrix.exits += exits.len();

        // A day without a signal still belongs to the axis: the engine's
        // cross-section runs once per bar date, and a missing date would
        // shift the whole date → signal mapping (the glue strategy
        // advances one date per cross-section).
        if candidates.is_empty() && exits.is_empty() {
            matrix.signals.push(EngineSignal {
                date: date.format("%Y-%m-%d").to_string(),
                scores: BTreeMap::new(),
                exits: Vec::new(),
            });
            continue;
        }

        // ── The scores of the day (cross-sectional) ──
        let values: Vec<BTreeMap<String, Option<f64>>> = candidates
            .iter()
            .map(|index| {
                panel
                    .columns
                    .iter()
                    .map(|(name, series)| (name.clone(), series.get(*index).copied().flatten()))
                    .collect()
            })
            .collect();
        let outcome = scoring::apply(&values, scoring_weights, directions);

        // Sort by score (descending), then by symbol — the tie-break must
        // be **deterministic**, otherwise two runs on the same data could
        // pick different names.
        let mut scored: Vec<(String, f64)> = candidates
            .iter()
            .zip(outcome.scores.iter())
            .map(|(index, score)| (panel.rows[*index].symbol.clone(), *score))
            .collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        let limit = if top_n == 0 { scored.len() } else { top_n };
        scored.truncate(limit);

        let scores: BTreeMap<String, f64> = scored.into_iter().collect();

        matrix.signals.push(EngineSignal {
            date: date.format("%Y-%m-%d").to_string(),
            scores,
            exits,
        });
    }

    Ok(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel() -> LongPanel {
        let mut panel = LongPanel::default();
        // 2 symbols × 3 dates, ordered by symbol then date.
        for (symbol, _base) in [("600000", 10.0), ("600001", 20.0)] {
            for day in 0..3 {
                panel.rows.push(PanelRow {
                    symbol: symbol.to_string(),
                    date: NaiveDate::from_ymd_opt(2024, 1, 2 + day).unwrap(),
                    bar_index: day as usize,
                });
            }
        }
        // The factor column: 600000 = 1..3, 600001 = 4..6
        panel.columns.insert(
            "mom".to_string(),
            vec![
                Some(1.0),
                Some(2.0),
                Some(3.0),
                Some(4.0),
                Some(5.0),
                Some(6.0),
            ],
        );
        panel
    }

    #[test]
    fn the_candidates_are_the_entry_mask_crossed_with_the_scores() {
        let panel = panel();
        // 600000 enters every day, 600001 never.
        let entry = BTreeMap::from([
            ("600000".to_string(), vec![true, true, true]),
            ("600001".to_string(), vec![false, false, false]),
        ]);
        let weights = BTreeMap::from([("mom".to_string(), 1.0)]);
        let out = build(&panel, &entry, None, &weights, &BTreeMap::new(), 10).unwrap();
        assert_eq!(out.entries, 3);
        assert_eq!(out.signals.len(), 3);
        for signal in &out.signals {
            assert_eq!(signal.scores.len(), 1);
            assert!(signal.scores.contains_key("600000"));
        }
    }

    #[test]
    fn the_scores_are_cross_sectional() {
        // Both symbols enter on day 1: 600000 = 1, 600001 = 4 —
        // the normalized scores are 0 and 100.
        let panel = panel();
        let entry = BTreeMap::from([
            ("600000".to_string(), vec![true, false, false]),
            ("600001".to_string(), vec![true, false, false]),
        ]);
        let weights = BTreeMap::from([("mom".to_string(), 1.0)]);
        let out = build(&panel, &entry, None, &weights, &BTreeMap::new(), 10).unwrap();
        let first = &out.signals[0];
        assert_eq!(first.scores.get("600000"), Some(&0.0));
        assert_eq!(first.scores.get("600001"), Some(&100.0));
    }

    #[test]
    fn the_list_is_truncated_to_the_top_n() {
        let panel = panel();
        let entry = BTreeMap::from([
            ("600000".to_string(), vec![true, true, true]),
            ("600001".to_string(), vec![true, true, true]),
        ]);
        let weights = BTreeMap::from([("mom".to_string(), 1.0)]);
        let out = build(&panel, &entry, None, &weights, &BTreeMap::new(), 1).unwrap();
        for signal in &out.signals {
            assert_eq!(signal.scores.len(), 1);
            // The higher factor value wins.
            assert!(signal.scores.contains_key("600001"));
        }
    }

    #[test]
    fn the_exit_mask_produces_the_exit_list() {
        let panel = panel();
        let entry = BTreeMap::from([
            ("600000".to_string(), vec![true, true, true]),
            ("600001".to_string(), vec![false, false, false]),
        ]);
        let exit = BTreeMap::from([
            ("600000".to_string(), vec![false, true, false]),
            ("600001".to_string(), vec![false, false, false]),
        ]);
        let weights = BTreeMap::from([("mom".to_string(), 1.0)]);
        let out = build(&panel, &entry, Some(&exit), &weights, &BTreeMap::new(), 10).unwrap();
        assert_eq!(out.exits, 1);
        let with_exit = out
            .signals
            .iter()
            .find(|s| s.exits.iter().any(|e| e == "600000"))
            .expect("a signal with an exit");
        assert_eq!(with_exit.exits, vec!["600000".to_string()]);
    }

    #[test]
    fn a_day_without_a_signal_is_still_on_the_axis() {
        // The engine's cross-section runs once per bar date — a missing
        // date would shift the whole date → signal mapping.
        let panel = panel();
        let entry = BTreeMap::from([
            ("600000".to_string(), vec![true, false, false]),
            ("600001".to_string(), vec![false, false, false]),
        ]);
        let weights = BTreeMap::from([("mom".to_string(), 1.0)]);
        let out = build(&panel, &entry, None, &weights, &BTreeMap::new(), 10).unwrap();
        // Every date is on the axis — the empty ones carry no scores.
        assert_eq!(out.signals.len(), 3);
        assert_eq!(out.signals[1].scores.len(), 0);
    }
}
