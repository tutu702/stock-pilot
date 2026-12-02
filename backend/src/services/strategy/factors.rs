//! Factor registry — the single source of truth for every derived value a
//! strategy may reference.
//!
//! A factor maps an id to a series computed from a symbol's daily bars.
//! Ids may carry a period suffix (`rsi14` → base `rsi` with `period=14`),
//! which keeps strategy documents readable while the maths stays in one
//! place.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde_json::Value;

use crate::services::indicators::{boll, ema, kdj, macd, rsi, sma};

use super::types::Params;

/// One bar of daily data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// Traded volume in lots (100 shares).
    pub volume: f64,
    /// Traded amount in yuan.
    pub amount: f64,
    /// Turnover rate in percent, when known.
    pub turnover_pct: Option<f64>,
}

/// A factor definition. `compute` returns a series aligned with the bars
/// it was given; `None` entries mark warm-up samples.
pub struct FactorDef {
    pub id: &'static str,
    pub label: &'static str,
    /// Name of the parameter carrying the period, when the factor has one.
    pub period_param: Option<&'static str>,
    /// The numeric parameters an id suffix may fill, in order. An empty
    /// list means the factor takes no numeric parameter.
    pub param_order: &'static [&'static str],
    /// Bars needed before the factor produces a value.
    pub warmup: fn(&Params) -> usize,
    pub compute: fn(&FactorCtx, &Params) -> Option<Vec<Option<f64>>>,
}

/// The static facts of an instrument — the values a factor may read
/// besides the bars.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProfileFacts {
    /// Price / earnings (static, from the last annual report).
    pub pe_ttm: Option<f64>,
    /// Price / book value.
    pub pb: Option<f64>,
    /// Market capitalisation in yuan.
    pub market_cap: Option<f64>,
    /// Free-float market capitalisation in yuan.
    pub float_cap: Option<f64>,
}

/// Per-symbol computation context. Holds the bars and caches both the raw
/// column vectors and the series of every factor that was requested.
pub struct FactorCtx<'a> {
    bars: &'a [Bar],
    profile: ProfileFacts,
    closes: Vec<f64>,
    opens: Vec<f64>,
    highs: Vec<f64>,
    lows: Vec<f64>,
    volumes: Vec<f64>,
    amounts: Vec<f64>,
    cache: RefCell<HashMap<String, Rc<Vec<Option<f64>>>>>,
}

impl<'a> FactorCtx<'a> {
    pub fn new(bars: &'a [Bar]) -> Self {
        Self::with_profile(bars, ProfileFacts::default())
    }

    /// The context of an instrument with its static facts.
    pub fn with_profile(bars: &'a [Bar], profile: ProfileFacts) -> Self {
        let mut opens = Vec::with_capacity(bars.len());
        let mut highs = Vec::with_capacity(bars.len());
        let mut lows = Vec::with_capacity(bars.len());
        let mut closes = Vec::with_capacity(bars.len());
        let mut volumes = Vec::with_capacity(bars.len());
        let mut amounts = Vec::with_capacity(bars.len());
        for b in bars {
            opens.push(b.open);
            highs.push(b.high);
            lows.push(b.low);
            closes.push(b.close);
            volumes.push(b.volume);
            amounts.push(b.amount);
        }
        FactorCtx {
            bars,
            profile,
            closes,
            opens,
            highs,
            lows,
            volumes,
            amounts,
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn bars(&self) -> &[Bar] {
        self.bars
    }

    /// The full series of a factor, `None` when the factor is unknown or
    /// cannot be computed for these bars.
    pub fn series(&self, id: &str, params: &Params) -> Option<Rc<Vec<Option<f64>>>> {
        let resolved = resolve(id)?;
        let mut merged = resolved.params;
        for (k, v) in params {
            merged.insert(k.clone(), v.clone());
        }
        let key = cache_key(resolved.def.id, &merged);
        if let Some(hit) = self.cache.borrow().get(&key) {
            return Some(hit.clone());
        }
        let series = (resolved.def.compute)(self, &merged)?;
        let rc = Rc::new(series);
        self.cache.borrow_mut().insert(key, rc.clone());
        Some(rc)
    }

    /// The latest value of a factor.
    pub fn latest(&self, id: &str, params: &Params) -> Option<f64> {
        let series = self.series(id, params)?;
        series.last().copied().flatten()
    }

    /// The value of a factor one bar before the latest.
    pub fn previous(&self, id: &str, params: &Params) -> Option<f64> {
        let series = self.series(id, params)?;
        if series.len() < 2 {
            return None;
        }
        series[series.len() - 2]
    }
}

/// Read access to factor values — implemented by the per-symbol context
/// and by anything that wants to evaluate a condition tree.
pub trait FactorSource {
    fn factor(&self, id: &str, params: &Params) -> Option<f64>;
    fn factor_prev(&self, id: &str, params: &Params) -> Option<f64>;
}

impl FactorSource for FactorCtx<'_> {
    fn factor(&self, id: &str, params: &Params) -> Option<f64> {
        self.latest(id, params)
    }

    fn factor_prev(&self, id: &str, params: &Params) -> Option<f64> {
        self.previous(id, params)
    }
}

/// A factor id resolved against the registry.
pub struct ResolvedFactor {
    pub def: &'static FactorDef,
    pub params: Params,
}

/// Resolve a factor id, optionally carrying a numeric suffix.
///
/// `rsi14` resolves to the `rsi` base with `period=14`,
/// `vol_ratio_5_20` to the `vol_ratio` base with `short=5` / `long=20`.
/// Returns `None` for unknown ids.
pub fn resolve(id: &str) -> Option<ResolvedFactor> {
    if let Some(def) = base(id) {
        return Some(ResolvedFactor {
            def,
            params: Params::new(),
        });
    }

    // Underscore form — `vol_ratio_5_20`, `ma_bias_20`.
    let tokens: Vec<&str> = id.split('_').collect();
    // The longest base prefix wins, so `ma_bias20` does not fall back to
    // a shorter base.
    for take in (1..tokens.len()).rev() {
        let prefix = tokens[..take].join("_");
        let Some(def) = base(&prefix) else { continue };
        if def.param_order.is_empty() {
            continue;
        }
        let rest = &tokens[take..];
        if rest.len() != def.param_order.len() {
            continue;
        }
        if let Some(params) = params_from_numbers(def, rest) {
            return Some(ResolvedFactor { def, params });
        }
    }

    // Compact form — `rsi14`, `ma20`.
    for def in REGISTRY {
        if def.param_order.len() != 1 {
            continue;
        }
        let Some(rest) = id.strip_prefix(def.id) else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(value) = rest.parse::<i64>() else {
            continue;
        };
        let mut params = Params::new();
        params.insert(def.param_order[0].to_string(), Value::from(value));
        return Some(ResolvedFactor { def, params });
    }
    None
}

/// Fill a factor's numeric parameters from the tokens of an id suffix.
fn params_from_numbers(def: &FactorDef, tokens: &[&str]) -> Option<Params> {
    let mut params = Params::new();
    for (name, token) in def.param_order.iter().zip(tokens) {
        let value = token.parse::<i64>().ok()?;
        params.insert((*name).to_string(), Value::from(value));
    }
    Some(params)
}

/// Look up a base factor definition.
pub fn base(id: &str) -> Option<&'static FactorDef> {
    REGISTRY.iter().find(|d| d.id == id)
}

/// Whether the id is known to the registry.
pub fn is_known(id: &str) -> bool {
    resolve(id).is_some()
}

/// The number of bars a factor needs before it yields a value.
pub fn warmup(id: &str, params: &Params) -> Option<usize> {
    let resolved = resolve(id)?;
    let mut merged = resolved.params;
    for (k, v) in params {
        merged.insert(k.clone(), v.clone());
    }
    Some((resolved.def.warmup)(&merged))
}

fn cache_key(id: &str, params: &Params) -> String {
    if params.is_empty() {
        return id.to_string();
    }
    let mut key = id.to_string();
    for (k, v) in params {
        key.push('|');
        key.push_str(k);
        key.push('=');
        key.push_str(&v.to_string());
    }
    key
}

// ---------------------------------------------------------------------------
// Parameter helpers
// ---------------------------------------------------------------------------

fn int_param(params: &Params, name: &str, default: usize) -> usize {
    params
        .get(name)
        .and_then(|v| v.as_i64())
        .map(|v| v.max(1) as usize)
        .unwrap_or(default)
}

fn period(params: &Params, default: usize) -> usize {
    int_param(params, "period", default)
}

// ---------------------------------------------------------------------------
// Factor implementations
// ---------------------------------------------------------------------------

fn series_of(values: &[f64]) -> Vec<Option<f64>> {
    values.iter().map(|v| Some(*v)).collect()
}

fn compute_close(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.closes))
}

fn compute_open(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.opens))
}

fn compute_high(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.highs))
}

fn compute_low(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.lows))
}

fn compute_volume(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.volumes))
}

fn compute_amount(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(series_of(&ctx.amounts))
}

fn compute_turnover_pct(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(ctx.bars.iter().map(|b| b.turnover_pct).collect())
}

fn compute_change_pct(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    let mut out = Vec::with_capacity(ctx.closes.len());
    let mut prev: Option<f64> = None;
    for &c in &ctx.closes {
        out.push(match prev {
            Some(p) if p.abs() > f64::EPSILON => Some((c - p) / p * 100.0),
            _ => None,
        });
        prev = Some(c);
    }
    Some(out)
}

fn compute_ma(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    Some(sma(&ctx.closes, period(p, 20)))
}

fn compute_ema(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    Some(ema(&ctx.closes, period(p, 20)))
}

fn compute_ma_bias(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let ma = sma(&ctx.closes, n);
    Some(
        ma.iter()
            .zip(&ctx.closes)
            .map(|(m, c)| match m {
                Some(v) if v.abs() > f64::EPSILON => Some((c - v) / v),
                _ => None,
            })
            .collect(),
    )
}

fn compute_macd_diff(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(macd(&ctx.closes, 12, 26, 9).0)
}

fn compute_macd_dea(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(macd(&ctx.closes, 12, 26, 9).1)
}

fn compute_macd_hist(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(macd(&ctx.closes, 12, 26, 9).2)
}

fn compute_rsi(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    Some(rsi(&ctx.closes, period(p, 14)))
}

fn compute_boll_pos(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let (upper, _mid, lower) = boll(&ctx.closes, n, 2.0);
    Some(
        upper
            .iter()
            .zip(&lower)
            .zip(&ctx.closes)
            .map(|((u, l), c)| match (u, l) {
                (Some(u), Some(l)) => {
                    let span = u - l;
                    if span.abs() > f64::EPSILON {
                        Some((c - l) / span)
                    } else {
                        Some(0.5)
                    }
                }
                _ => None,
            })
            .collect(),
    )
}

fn compute_boll_width(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let (upper, mid, lower) = boll(&ctx.closes, n, 2.0);
    Some(
        upper
            .iter()
            .zip(&lower)
            .zip(&mid)
            .map(|((u, l), m)| match (u, l, m) {
                (Some(u), Some(l), Some(m)) if m.abs() > f64::EPSILON => Some((u - l) / m),
                _ => None,
            })
            .collect(),
    )
}

fn compute_kdj_k(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(kdj(&ctx.highs, &ctx.lows, &ctx.closes, 9, 3, 3).0)
}

fn compute_kdj_d(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(kdj(&ctx.highs, &ctx.lows, &ctx.closes, 9, 3, 3).1)
}

fn compute_kdj_j(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(kdj(&ctx.highs, &ctx.lows, &ctx.closes, 9, 3, 3).2)
}

fn compute_vol_ratio(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let short = int_param(p, "short", 5);
    let long = int_param(p, "long", 20);
    if short >= long {
        return None;
    }
    let n = ctx.volumes.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i + 1 < long {
            out.push(None);
            continue;
        }
        let recent: f64 = ctx.volumes[i + 1 - short..=i].iter().sum::<f64>() / short as f64;
        let baseline: f64 =
            ctx.volumes[i + 1 - long..i + 1 - short].iter().sum::<f64>() / (long - short) as f64;
        out.push(if baseline.abs() > f64::EPSILON {
            Some(recent / baseline)
        } else {
            Some(0.0)
        });
    }
    Some(out)
}

fn compute_high_break(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let len = ctx.highs.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        if i < n {
            out.push(None);
            continue;
        }
        let prev_high = ctx.highs[i - n..i]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        out.push(Some(ctx.closes[i] - prev_high));
    }
    Some(out)
}

fn compute_low_break(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let len = ctx.lows.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        if i < n {
            out.push(None);
            continue;
        }
        let prev_low = ctx.lows[i - n..i]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        out.push(Some(prev_low - ctx.closes[i]));
    }
    Some(out)
}

fn compute_momentum(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 20);
    let len = ctx.closes.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        if i < n {
            out.push(None);
            continue;
        }
        let base = ctx.closes[i - n];
        out.push(if base.abs() > f64::EPSILON {
            Some(ctx.closes[i] / base - 1.0)
        } else {
            None
        });
    }
    Some(out)
}

fn compute_atr(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    let n = period(p, 14);
    let len = ctx.bars.len();
    if len < 2 {
        return Some(vec![None; len]);
    }
    let mut tr = Vec::with_capacity(len);
    tr.push(ctx.highs[0] - ctx.lows[0]);
    for i in 1..len {
        let prev_close = ctx.closes[i - 1];
        let range = (ctx.highs[i] - ctx.lows[i])
            .abs()
            .max((ctx.highs[i] - prev_close).abs())
            .max((ctx.lows[i] - prev_close).abs());
        tr.push(range);
    }
    Some(sma(&tr, n))
}

fn compute_amount_ma(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    Some(sma(&ctx.amounts, period(p, 20)))
}

fn compute_volume_ma(ctx: &FactorCtx, p: &Params) -> Option<Vec<Option<f64>>> {
    Some(sma(&ctx.volumes, period(p, 20)))
}

fn compute_pe_ttm(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(vec![ctx.profile.pe_ttm; ctx.bars.len()])
}

fn compute_pb(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(vec![ctx.profile.pb; ctx.bars.len()])
}

fn compute_market_cap(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(vec![ctx.profile.market_cap; ctx.bars.len()])
}

fn compute_float_cap(ctx: &FactorCtx, _p: &Params) -> Option<Vec<Option<f64>>> {
    Some(vec![ctx.profile.float_cap; ctx.bars.len()])
}

fn warmup_one(_p: &Params) -> usize {
    1
}

fn warmup_period(p: &Params) -> usize {
    period(p, 20)
}

fn warmup_rsi(p: &Params) -> usize {
    period(p, 14) + 1
}

fn warmup_macd(_p: &Params) -> usize {
    35
}

fn warmup_kdj(_p: &Params) -> usize {
    12
}

fn warmup_atr(p: &Params) -> usize {
    period(p, 14) + 1
}

fn warmup_vol_ratio(p: &Params) -> usize {
    int_param(p, "long", 20)
}

/// Every base factor the engine knows about.
static REGISTRY: &[FactorDef] = &[
    FactorDef {
        id: "close",
        label: "收盘价",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_close,
    },
    FactorDef {
        id: "open",
        label: "开盘价",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_open,
    },
    FactorDef {
        id: "high",
        label: "最高价",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_high,
    },
    FactorDef {
        id: "low",
        label: "最低价",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_low,
    },
    FactorDef {
        id: "volume",
        label: "成交量",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_volume,
    },
    FactorDef {
        id: "amount",
        label: "成交额",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_amount,
    },
    FactorDef {
        id: "turnover_pct",
        label: "换手率",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_turnover_pct,
    },
    FactorDef {
        id: "change_pct",
        label: "涨跌幅",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_change_pct,
    },
    FactorDef {
        id: "ma",
        label: "均线",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_ma,
    },
    FactorDef {
        id: "ema",
        label: "指数均线",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_ema,
    },
    FactorDef {
        id: "ma_bias",
        label: "均线乖离率",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_ma_bias,
    },
    FactorDef {
        id: "macd_diff",
        label: "MACD DIF",
        period_param: None,
        param_order: &[],
        warmup: warmup_macd,
        compute: compute_macd_diff,
    },
    FactorDef {
        id: "macd_dea",
        label: "MACD DEA",
        period_param: None,
        param_order: &[],
        warmup: warmup_macd,
        compute: compute_macd_dea,
    },
    FactorDef {
        id: "macd_hist",
        label: "MACD 柱",
        period_param: None,
        param_order: &[],
        warmup: warmup_macd,
        compute: compute_macd_hist,
    },
    FactorDef {
        id: "rsi",
        label: "RSI",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_rsi,
        compute: compute_rsi,
    },
    FactorDef {
        id: "boll_pos",
        label: "布林带位置",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_boll_pos,
    },
    FactorDef {
        id: "boll_width",
        label: "布林带宽度",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_boll_width,
    },
    FactorDef {
        id: "kdj_k",
        label: "KDJ K",
        period_param: None,
        param_order: &[],
        warmup: warmup_kdj,
        compute: compute_kdj_k,
    },
    FactorDef {
        id: "kdj_d",
        label: "KDJ D",
        period_param: None,
        param_order: &[],
        warmup: warmup_kdj,
        compute: compute_kdj_d,
    },
    FactorDef {
        id: "kdj_j",
        label: "KDJ J",
        period_param: None,
        param_order: &[],
        warmup: warmup_kdj,
        compute: compute_kdj_j,
    },
    FactorDef {
        id: "vol_ratio",
        label: "量比",
        period_param: None,
        param_order: &["short", "long"],
        warmup: warmup_vol_ratio,
        compute: compute_vol_ratio,
    },
    FactorDef {
        id: "high_break",
        label: "创 N 日新高幅度",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_high_break,
    },
    FactorDef {
        id: "low_break",
        label: "创 N 日新低幅度",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_low_break,
    },
    FactorDef {
        id: "momentum",
        label: "N 日动量",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_momentum,
    },
    FactorDef {
        id: "atr",
        label: "ATR",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_atr,
        compute: compute_atr,
    },
    FactorDef {
        id: "amount_ma",
        label: "成交额均线",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_amount_ma,
    },
    FactorDef {
        id: "volume_ma",
        label: "成交量均线",
        period_param: Some("period"),
        param_order: &["period"],
        warmup: warmup_period,
        compute: compute_volume_ma,
    },
    FactorDef {
        id: "pe_ttm",
        label: "市盈率 TTM",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_pe_ttm,
    },
    FactorDef {
        id: "pb",
        label: "市净率",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_pb,
    },
    FactorDef {
        id: "market_cap",
        label: "总市值",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_market_cap,
    },
    FactorDef {
        id: "float_cap",
        label: "流通市值",
        period_param: None,
        param_order: &[],
        warmup: warmup_one,
        compute: compute_float_cap,
    },
];

/// Every registered factor id, for diagnostics and the settings dialog.
pub fn known_ids() -> Vec<&'static str> {
    REGISTRY.iter().map(|d| d.id).collect()
}

/// Label of a factor id, falling back to the id itself.
pub fn label_of(id: &str) -> String {
    match resolve(id) {
        Some(r) => r.def.label.to_string(),
        None => id.to_string(),
    }
}

/// Convenience alias so callers can pass a plain map.
pub type FactorParams = BTreeMap<String, Value>;

#[cfg(test)]
mod tests {
    use super::*;

    fn bars(n: usize) -> Vec<Bar> {
        (0..n)
            .map(|i| Bar {
                open: 10.0 + i as f64,
                high: 10.5 + i as f64,
                low: 9.5 + i as f64,
                close: 10.0 + i as f64,
                volume: 1000.0 + i as f64 * 10.0,
                amount: 10000.0 + i as f64 * 100.0,
                turnover_pct: Some(1.0),
            })
            .collect()
    }

    #[test]
    fn exact_ids_resolve_without_parameters() {
        let r = resolve("macd_diff").expect("known factor");
        assert_eq!(r.def.id, "macd_diff");
        assert!(r.params.is_empty());
    }

    #[test]
    fn period_suffix_resolves_to_base_factor() {
        let r = resolve("rsi14").expect("known factor");
        assert_eq!(r.def.id, "rsi");
        assert_eq!(r.params.get("period"), Some(&serde_json::json!(14)));
    }

    #[test]
    fn underscore_ids_keep_their_suffix() {
        let r = resolve("ma_bias20").expect("known factor");
        assert_eq!(r.def.id, "ma_bias");
        assert_eq!(r.params.get("period"), Some(&serde_json::json!(20)));
    }

    #[test]
    fn unknown_ids_do_not_resolve() {
        assert!(resolve("not_a_factor").is_none());
        assert!(!is_known("not_a_factor"));
    }

    #[test]
    fn ma_bias_matches_the_underlying_average() {
        let b = bars(30);
        let ctx = FactorCtx::new(&b);
        let bias = ctx.latest("ma_bias20", &Params::new()).expect("value");
        let ma = ctx.latest("ma20", &Params::new()).expect("value");
        let close = ctx.latest("close", &Params::new()).expect("value");
        assert!((bias - (close - ma) / ma).abs() < 1e-9);
    }

    #[test]
    fn factors_need_enough_bars() {
        let b = bars(5);
        let ctx = FactorCtx::new(&b);
        assert!(ctx.latest("ma20", &Params::new()).is_none());
        assert!(ctx.latest("close", &Params::new()).is_some());
    }

    #[test]
    fn high_break_is_positive_on_a_new_high() {
        let mut b = bars(25);
        // Push the last close above every previous high.
        b[24].close = 100.0;
        b[24].high = 100.0;
        let ctx = FactorCtx::new(&b);
        let v = ctx.latest("high_break20", &Params::new()).expect("value");
        assert!(v > 0.0);
    }

    #[test]
    fn warmup_is_reported_per_factor() {
        assert_eq!(warmup("rsi14", &Params::new()), Some(15));
        assert_eq!(warmup("close", &Params::new()), Some(1));
    }
}
