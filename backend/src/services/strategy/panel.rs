//! The long panel — one row per (symbol, date) — and the mask that comes
//! back from it (方案 §7.9.7 的"逐日掩码契约")。
//!
//! ★ Why a long panel: the **backtest** needs an entry mask for **every
//!   day**, not just the as-of day. A snapshot panel (one row per symbol)
//!   can answer "which stocks are selected today"; only a long panel can
//!   answer "on which days did each stock qualify".
//!
//! ★ The gate (方案 §13 的 M4 验收项): a hello-world strategy on the
//!   \`polars_expr\` backend must return a mask that is true on **more
//!   than one day** — otherwise the backtest would degenerate into a
//!   straight line (one entry, one exit).
//!
//! The panel is built on the Rust side and the **factors are materialised
//! here** (§7.2 第五条): the strategy only reads columns.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use super::data::{self, MarketData};
use super::factors::FactorCtx;
use super::types::{Params, StrategyDefinition};

/// One row of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelRow {
    /// The instrument.
    pub symbol: String,
    /// The trade date.
    pub date: NaiveDate,
    /// The index of the bar inside the instrument's series.
    pub bar_index: usize,
}

/// The long panel — the rows and the columns, both in the same order.
#[derive(Debug, Clone, Default)]
pub struct LongPanel {
    /// The row keys.
    pub rows: Vec<PanelRow>,
    /// The columns — one array per column, one value per row.
    pub columns: BTreeMap<String, Vec<Option<f64>>>,
}

impl LongPanel {
    /// The number of rows.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the panel is empty.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The mask of the **last bar** of every instrument — the snapshot the
    /// screener needs.
    ///
    /// A symbol that has no bar on the as-of date simply has no entry.
    pub fn last_bar_mask(&self, mask: &[bool]) -> BTreeMap<String, bool> {
        let mut out = BTreeMap::new();
        // The last row wins — the rows are grouped by symbol.
        for (index, row) in self.rows.iter().enumerate() {
            out.insert(
                row.symbol.clone(),
                mask.get(index).copied().unwrap_or(false),
            );
        }
        out
    }

    /// The mask as a per-instrument series — the backtest's entry matrix.
    pub fn per_symbol_mask(&self, mask: &[bool]) -> BTreeMap<String, Vec<bool>> {
        let mut out: BTreeMap<String, Vec<bool>> = BTreeMap::new();
        for (index, row) in self.rows.iter().enumerate() {
            out.entry(row.symbol.clone())
                .or_default()
                .push(mask.get(index).copied().unwrap_or(false));
        }
        out
    }

    /// The date of every row of one instrument.
    pub fn dates_of(&self, symbol: &str) -> Vec<NaiveDate> {
        self.rows
            .iter()
            .filter(|row| row.symbol == symbol)
            .map(|row| row.date)
            .collect()
    }
}

/// Build the long panel of one strategy.
///
/// The columns are exactly the ones the strategy declared in
/// \`REQUIRED_FEATURES\` (plus the columns it derived from \`pl.col\`); a
/// column the factor registry does not know is carried as \`None\` — the
/// strategy then sees a null and must treat it as "no signal" (§7.2).
pub fn build_long_panel(
    market: &MarketData,
    def: &StrategyDefinition,
    params: &Params,
    extra_columns: &BTreeSet<String>,
) -> LongPanel {
    let mut panel = LongPanel::default();
    // ★ The columns are `REQUIRED_FEATURES` **plus the scoring factors**.
    //   The backtest scores the candidates with the strategy's own scoring
    //   table (Rust `scoring`, the one and only scoring kernel) — a
    //   scoring factor that is not in the panel would silently score 0 for
    //   everyone, and the candidates would be ordered by **symbol name**
    //   instead of by the factor. That is a silent quality bug, so the
    //   scoring factors are materialised here too.
    let mut wanted: Vec<String> = def.required_features.iter().cloned().collect();
    for factor in def.scoring.keys() {
        if !wanted.contains(factor) {
            wanted.push(factor.clone());
        }
    }
    // ★ 信号的依赖列（方案 §7.1）—— 信号的表达式引用的列/因子必须在
    //   面板上，否则求值时缺列，掩码会静默变空。
    for column in extra_columns {
        if !wanted.contains(column) {
            wanted.push(column.clone());
        }
    }

    // ★ csg_* 是**引擎给的列**（信号的求值结果，方案 §7.1）——
    //   跟 date 一样，不从行情里取。策略里写了 pl.col("csg_x") 时，
    //   loader 会把它记进 REQUIRED_FEATURES；这里**必须跳过** ——
    //   否则面板里会多出一列全 null 的 csg_x，它既不是信号的值，
    //   又会和信号求值的结果列撞名。
    wanted.retain(|column| {
        // csg_ 前缀 + **策略因子注册表里没有** —— 那是信号的结果列。
        // 注册表里有的照留（将来真有因子叫 csg_xxx 时不会被误伤）。
        !(column.starts_with("csg_") && !super::factors::is_known(column))
    });

    // The instruments in a stable order — the panel's row order must be
    // reproducible, otherwise the mask cannot be mapped back.
    let mut codes: Vec<&String> = market.series.keys().collect();
    codes.sort();

    for code in codes {
        let Some(series) = market.series.get(code) else {
            continue;
        };
        if series.bars.is_empty() {
            continue;
        }
        let Some(profile) = market.profiles.get(code) else {
            continue;
        };
        let last = series.bars.last().expect("non-empty");
        let ctx = FactorCtx::with_profile(
            &series.bars,
            super::factors::ProfileFacts {
                pe_ttm: profile.pe_ttm,
                pb: profile.pb,
                market_cap: profile.total_shares.map(|s| last.close * s),
                float_cap: profile.float_shares.map(|s| last.close * s),
            },
        );

        // The factor series, computed once per column.
        let mut series_by_column: Vec<(String, Vec<Option<f64>>)> = Vec::new();
        for column in &wanted {
            series_by_column.push((column.clone(), column_series(&ctx, column, params)));
        }

        for bar_index in 0..series.bars.len() {
            let date = series.dates.get(bar_index).copied().unwrap_or(market.as_of);
            panel.rows.push(PanelRow {
                symbol: code.clone(),
                date,
                bar_index,
            });
            for (column, values) in &series_by_column {
                panel
                    .columns
                    .entry(column.clone())
                    .or_default()
                    .push(values.get(bar_index).copied().flatten());
            }
        }
    }

    panel
}

/// The full series of one panel column.
///
/// * \`lag{n}_{factor}\` — the factor's value n bars ago (the engine's
///   lagged columns, §7.2);
/// * a **base** factor id (\`high_break\`) — the strategy's parameters
///   override the factor's parameters **by name** (\`period\` → \`period\`);
/// * a **resolved** factor id (\`ma20\`) — the baked-in numbers win, the
///   strategy's parameters do not override them.
pub fn column_series(ctx: &FactorCtx, column: &str, params: &Params) -> Vec<Option<f64>> {
    if let Some(rest) = column.strip_prefix("lag") {
        if let Some((count, factor)) = rest.split_once('_') {
            if let Ok(n) = count.parse::<usize>() {
                let effective = factor_params(factor, params);
                let series = ctx
                    .series(factor, &effective)
                    .map(|s| s.as_ref().clone())
                    .unwrap_or_default();
                // Shift the series n bars to the right.
                let mut out = vec![None; series.len()];
                for (index, value) in series.iter().enumerate() {
                    if index + n < out.len() {
                        out[index + n] = *value;
                    }
                }
                return out;
            }
        }
        return Vec::new();
    }
    if !super::factors::is_known(column) {
        return Vec::new();
    }
    let effective = factor_params(column, params);
    ctx.series(column, &effective)
        .map(|s| s.as_ref().clone())
        .unwrap_or_default()
}

/// The parameters a factor column is computed with.
pub fn factor_params(column: &str, params: &Params) -> Params {
    match super::factors::resolve(column) {
        // A base id — the strategy's parameters win.
        Some(resolved) if resolved.params.is_empty() => params.clone(),
        // A resolved id (\`ma20\`) — its own numbers win.
        _ => Params::new(),
    }
}

/// The market window a strategy needs, in bars.
pub fn window_bars(def: &StrategyDefinition, factor_warmup: usize) -> usize {
    let declared = def.lookback_days.unwrap_or(60);
    declared.max(factor_warmup).max(60)
}

/// Whether the instrument profile is tradable for the strategy.
pub fn is_tradable(profile: &data::InstrumentProfile, asset_types: &[String]) -> bool {
    asset_types.is_empty() || asset_types.iter().any(|a| a == &profile.asset_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::strategy::data::{InstrumentProfile, SymbolSeries};
    use crate::services::strategy::factors::Bar;
    use crate::services::strategy::types::ExecutionBackend;
    use std::collections::HashMap;

    fn bar(close: f64) -> Bar {
        Bar {
            open: close,
            high: close,
            low: close,
            close,
            volume: 1_000_000.0,
            amount: close * 1_000_000.0,
            turnover_pct: Some(2.0),
        }
    }

    fn market() -> MarketData {
        let dates = vec![
            NaiveDate::from_ymd_opt(2024, 1, 2).unwrap(),
            NaiveDate::from_ymd_opt(2024, 1, 3).unwrap(),
            NaiveDate::from_ymd_opt(2024, 1, 4).unwrap(),
        ];
        let mut series = HashMap::new();
        for (code, closes) in [
            ("SH600519", vec![10.0, 11.0, 12.0]),
            ("SZ000001", vec![20.0, 19.0, 18.0]),
        ] {
            // The series is ordered oldest first -- bars and dates alike.
            let dates = dates.clone();
            series.insert(
                code.to_string(),
                SymbolSeries {
                    code: code.to_string(),
                    bars: closes.iter().map(|c| bar(*c)).collect(),
                    dates,
                },
            );
        }
        let mut profiles = HashMap::new();
        for code in ["SH600519", "SZ000001"] {
            profiles.insert(
                code.to_string(),
                InstrumentProfile {
                    code: code.to_string(),
                    name: "测试".to_string(),
                    asset_type: "stock".to_string(),
                    total_shares: Some(1e9),
                    float_shares: Some(1e9),
                    pe_ttm: Some(20.0),
                    pb: Some(2.0),
                    is_st: false,
                },
            );
        }
        MarketData {
            as_of: NaiveDate::from_ymd_opt(2024, 1, 4).unwrap(),
            profiles,
            series,
        }
    }

    fn def() -> StrategyDefinition {
        StrategyDefinition {
            id: "demo".into(),
            name: "demo".into(),
            description: String::new(),
            asset_types: vec!["stock".into()],
            timeframes: vec!["1d".into()],
            tags: Vec::new(),
            category: Default::default(),
            research_only: false,
            params: Vec::new(),
            basic_filter: Default::default(),
            entry: None,
            exit: None,
            stop_loss: None,
            take_profit: None,
            max_hold_days: None,
            lookback_days: Some(60),
            scoring: Default::default(),
            scoring_directions: Default::default(),
            execution_backend: ExecutionBackend::PolarsExpr,
            code_sha256: None,
            code_path: None,
            required_features: ["close".to_string(), "rsi14".to_string()]
                .into_iter()
                .collect(),
            entry_signals: Vec::new(),
            exit_signals: Vec::new(),
        }
    }

    /// The panel has one row per (symbol, date) and the rows are grouped
    /// by symbol — the mask can be mapped back only if the order is stable.
    #[test]
    fn the_panel_has_one_row_per_symbol_and_date() {
        let panel = build_long_panel(&market(), &def(), &Params::new(), &BTreeSet::new());
        assert_eq!(panel.len(), 6);
        assert_eq!(panel.rows[0].symbol, "SH600519");
        assert_eq!(panel.rows[3].symbol, "SZ000001");
        assert_eq!(
            panel.dates_of("SH600519"),
            vec![
                NaiveDate::from_ymd_opt(2024, 1, 2).unwrap(),
                NaiveDate::from_ymd_opt(2024, 1, 3).unwrap(),
                NaiveDate::from_ymd_opt(2024, 1, 4).unwrap()
            ]
        );
    }

    /// Every column has exactly one value per row.
    #[test]
    fn every_column_has_one_value_per_row() {
        let panel = build_long_panel(&market(), &def(), &Params::new(), &BTreeSet::new());
        for (column, values) in &panel.columns {
            assert_eq!(values.len(), panel.len(), "{column}");
        }
        assert!(panel.columns.contains_key("close"));
        assert!(panel.columns.contains_key("rsi14"));
    }

    /// The mask maps back to the instruments — the snapshot takes the last
    /// bar of every instrument.
    #[test]
    fn the_mask_maps_back_to_the_instruments() {
        let panel = build_long_panel(&market(), &def(), &Params::new(), &BTreeSet::new());
        // 600519 is selected on the last two days, 000001 never.
        let mask = vec![true, true, false, false, false, false];
        let snapshot = panel.last_bar_mask(&mask);
        assert_eq!(snapshot.get("SH600519"), Some(&false));
        assert_eq!(snapshot.get("SZ000001"), Some(&false));

        // The per-symbol series keeps every day.
        let series = panel.per_symbol_mask(&mask);
        assert_eq!(series.get("SH600519").unwrap(), &vec![true, true, false]);
        assert_eq!(series.get("SZ000001").unwrap(), &vec![false, false, false]);
    }

    /// The lagged column is the factor shifted n bars to the right.
    #[test]
    fn a_lagged_column_is_shifted() {
        let mut def = def();
        def.required_features = ["close".to_string(), "lag1_close".to_string()]
            .into_iter()
            .collect();
        let panel = build_long_panel(&market(), &def, &Params::new(), &BTreeSet::new());
        let close = panel.columns.get("close").unwrap();
        let lag = panel.columns.get("lag1_close").unwrap();
        assert_eq!(close[0], Some(10.0));
        assert_eq!(lag[0], None);
        assert_eq!(lag[1], Some(10.0));
        assert_eq!(lag[2], Some(11.0));
    }
}
