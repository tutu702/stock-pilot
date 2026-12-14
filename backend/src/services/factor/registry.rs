//! 内置因子目录 —— 注册表、id 解析、依赖拓扑与预热推导（方案 §6.2 / §6.3）。
//!
//! ★ **口径不变**：本目录的每个公式都与既有 `services/strategy/factors.rs`
//!   的同名因子**同口径**（同一个 `close/ma(n)/rsi(n)` 定义），迁移到 Polars
//!   只是换了求值引擎，不是换因子。逐票等价性回归是 M4 的验收项。
//!
//! ★ **求值分组是硬要求**：polars 0.49.1 里 `expr.rolling_*(..).over("symbol")`
//!   **不会**按 symbol 切窗口（实测：窗口跨到了上一只票），`over` 的窗口函数
//!   是在**整张表**上算完再映射回分组。真正按标的切窗口的办法只有
//!   `group_by(symbol).agg(expr).explode(..)` —— 所以每个因子都带一个
//!   `scope`，求值器据此选择分组键（`symbol` 或 `date`）。

use std::collections::{BTreeMap, BTreeSet};

use polars::prelude::*;
use polars_arrow::legacy::kernels::ewm::EWMOptions;

use super::spec::{
    AssetType, FactorDType, FactorDirection, FactorGroup, FactorKind, FactorSpec, FactorUnit,
    Formula, PitPolicy,
};
use super::FactorError;

/// 面板的分组键 —— 因子在哪个维度上分组求值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FactorScope {
    /// 时序因子：按标的分组（窗口在票内滚动）。
    BySymbol,
    /// 截面因子：按交易日分组（同一天的所有票一起算）。
    ByDate,
}

/// 因子的数值参数。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Params {
    values: BTreeMap<String, f64>,
}

impl Params {
    /// An empty parameter set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from `(name, value)` pairs.
    pub fn from_pairs(pairs: &[(&str, f64)]) -> Self {
        let mut values = BTreeMap::new();
        for (k, v) in pairs {
            values.insert((*k).to_string(), *v);
        }
        Self { values }
    }

    /// The value of `key`, or `default` when it is absent.
    pub fn get(&self, key: &str, default: f64) -> f64 {
        self.values.get(key).copied().unwrap_or(default)
    }

    /// The value of `key` as a positive integer (at least 1).
    pub fn int(&self, key: &str, default: usize) -> usize {
        let v = self.get(key, default as f64);
        if v.is_finite() && v >= 1.0 {
            v as usize
        } else {
            default
        }
    }

    /// The parameter set as a map.
    pub fn as_map(&self) -> &BTreeMap<String, f64> {
        &self.values
    }
}

/// 一个内置因子的定义。
#[derive(Debug, Clone, Copy)]
pub struct BuiltinDef {
    /// 基础 id（`rsi` / `ma`）—— 周期后缀是它的实例，不是新的定义。
    pub id: &'static str,
    /// 中文显示名。
    pub label: &'static str,
    /// 展示分组。
    pub group: FactorGroup,
    /// 类别。
    pub kind: FactorKind,
    /// 方向。
    pub direction: FactorDirection,
    /// 单位。
    pub unit: FactorUnit,
    /// PIT 口径。
    pub pit: PitPolicy,
    /// 默认参数（顺序即参数的顺序）。
    pub params: &'static [(&'static str, f64)],
    /// 依赖的**底层列**。
    pub columns: &'static [&'static str],
    /// 依赖的**其它因子**（因子叠因子）。
    pub factor_deps: &'static [&'static str],
    /// 求值分组。
    pub scope: FactorScope,
    /// 预热根数。
    pub warmup: fn(&Params) -> u16,
    /// 表达式构造。
    pub build: fn(&Params) -> Expr,
}

/// 一个可被直接引用的因子实例（基础 id + 固定参数）。
#[derive(Debug, Clone, Copy)]
pub struct Instance {
    /// 实例 id（`rsi14` / `vol_ratio_5_20`）。
    pub id: &'static str,
    /// 基础 id。
    pub base: &'static str,
    /// 参数。
    pub params: &'static [(&'static str, f64)],
}

// ---------------------------------------------------------------------------
// 表达式辅助
// ---------------------------------------------------------------------------

/// 定长滚动窗口。
///
/// `min_periods = 1`：**前 n-1 根不能是全 null** —— 面板的第一天也要有值，
/// 否则整列从某天起才非空，下游的截面统计会被这段空白污染。
fn roll(n: usize) -> RollingOptionsFixedWindow {
    RollingOptionsFixedWindow {
        window_size: n.max(1),
        min_periods: 1,
        weights: None,
        center: false,
        fn_params: None,
    }
}

/// 指数移动平均的窗口参数（`alpha = 2 / (n + 1)`）。
///
/// `adjust = false` → 递归式 EMA，与既有 `services/indicators.rs::ema`
/// 同口径（该函数用首个收盘价播种，不做偏差修正）。
fn ewm(period: usize) -> EWMOptions {
    EWMOptions {
        alpha: 2.0 / (period as f64 + 1.0),
        adjust: false,
        bias: false,
        min_periods: 1,
        ignore_nulls: true,
    }
}

/// Wilder 平滑（RSI 用）：`alpha = 1 / n`，不带偏差修正。
fn ewm_wilder(period: usize) -> EWMOptions {
    EWMOptions {
        alpha: 1.0 / period as f64,
        adjust: false,
        bias: false,
        min_periods: 1,
        ignore_nulls: true,
    }
}

/// `a / b`，分母为 0 时给 0 而不是 inf。
fn safe_div(num: Expr, den: Expr) -> Expr {
    when(den.clone().eq(lit(0.0)))
        .then(lit(0.0))
        .otherwise(num / den)
}

// ---------------------------------------------------------------------------
// 表达式构造
// ---------------------------------------------------------------------------

fn expr_close(_p: &Params) -> Expr {
    col("close")
}
fn expr_open(_p: &Params) -> Expr {
    col("open")
}
fn expr_high(_p: &Params) -> Expr {
    col("high")
}
fn expr_low(_p: &Params) -> Expr {
    col("low")
}
fn expr_volume(_p: &Params) -> Expr {
    col("volume")
}
fn expr_amount(_p: &Params) -> Expr {
    col("amount")
}
fn expr_turnover(_p: &Params) -> Expr {
    col("turnover_pct")
}
fn expr_change_pct(_p: &Params) -> Expr {
    col("change_pct")
}
fn expr_prev_close(_p: &Params) -> Expr {
    col("prev_close")
}
fn expr_vwap(_p: &Params) -> Expr {
    col("vwap")
}
fn expr_pe_ttm(_p: &Params) -> Expr {
    col("pe_ttm")
}
fn expr_pb(_p: &Params) -> Expr {
    col("pb")
}
fn expr_market_cap(_p: &Params) -> Expr {
    col("market_cap")
}
fn expr_float_cap(_p: &Params) -> Expr {
    col("float_cap")
}
fn expr_consecutive_limit_ups(_p: &Params) -> Expr {
    col("consecutive_limit_ups")
}

fn expr_ma(p: &Params) -> Expr {
    col("close").rolling_mean(roll(p.int("period", 20)))
}

fn expr_ema(p: &Params) -> Expr {
    col("close").ewm_mean(ewm(p.int("period", 20)))
}

fn expr_ma_bias(p: &Params) -> Expr {
    let ma = expr_ma(p);
    safe_div(col("close") - ma.clone(), ma)
}

fn expr_momentum(p: &Params) -> Expr {
    let n = p.int("period", 20);
    safe_div(col("close"), col("close").shift(lit(n as i64))) - lit(1.0)
}

fn expr_rsi(p: &Params) -> Expr {
    let n = p.int("period", 14);
    // 逐日涨跌：close - close.shift(1)。
    let delta = col("close") - col("close").shift(lit(1));
    let gain = delta.clone().clip_min(lit(0.0));
    let loss = (delta * lit(-1.0)).clip_min(lit(0.0));
    let avg_gain = gain.ewm_mean(ewm_wilder(n));
    let avg_loss = loss.ewm_mean(ewm_wilder(n));
    lit(100.0) - lit(100.0) / (lit(1.0) + safe_div(avg_gain, avg_loss))
}

fn expr_macd_diff(_p: &Params) -> Expr {
    col("close").ewm_mean(ewm(12)) - col("close").ewm_mean(ewm(26))
}

fn expr_macd_dea(_p: &Params) -> Expr {
    expr_macd_diff(&Params::new()).ewm_mean(ewm(9))
}

fn expr_macd_hist(_p: &Params) -> Expr {
    (expr_macd_diff(&Params::new()) - expr_macd_dea(&Params::new())) * lit(2.0)
}

fn expr_boll_pos(p: &Params) -> Expr {
    let n = p.int("period", 20);
    let mid = col("close").rolling_mean(roll(n));
    let std = col("close").rolling_std(roll(n));
    // (close - lower) / (upper - lower)，带散度为 0 时给 0.5（与既有实现一致）。
    let span = std.clone() * lit(4.0);
    when(span.clone().eq(lit(0.0)))
        .then(lit(0.5))
        .otherwise(safe_div(
            col("close") - (mid.clone() - std.clone() * lit(2.0)),
            span,
        ))
}

fn expr_boll_width(p: &Params) -> Expr {
    let n = p.int("period", 20);
    let mid = col("close").rolling_mean(roll(n));
    let std = col("close").rolling_std(roll(n));
    safe_div(std * lit(4.0), mid)
}

fn expr_kdj_raw(p: &Params) -> Expr {
    let n = p.int("period", 9);
    let hh = col("high").rolling_max(roll(n));
    let ll = col("low").rolling_min(roll(n));
    // 原始 %K = (close - ll) / (hh - ll)；区间为 0 时给 50。
    let span = hh.clone() - ll.clone();
    when(span.clone().eq(lit(0.0)))
        .then(lit(50.0))
        .otherwise(safe_div(col("close") - ll, span) * lit(100.0))
}

fn expr_kdj_k(p: &Params) -> Expr {
    expr_kdj_raw(p).rolling_mean(roll(p.int("k_smooth", 3)))
}

fn expr_kdj_d(p: &Params) -> Expr {
    expr_kdj_k(p).rolling_mean(roll(p.int("d_smooth", 3)))
}

fn expr_kdj_j(p: &Params) -> Expr {
    expr_kdj_k(p) * lit(3.0) - expr_kdj_d(p) * lit(2.0)
}

fn expr_vol_ratio(p: &Params) -> Expr {
    let short = p.int("short", 5);
    let long = p.int("long", 20);
    // 量比 = 近 short 日均量 / 前 (long - short) 日均量（与既有实现同口径）。
    let recent = col("volume").rolling_mean(roll(short));
    let baseline = col("volume")
        .shift(lit((long - short) as i64))
        .rolling_mean(roll(long - short));
    safe_div(recent, baseline)
}

fn expr_high_break(p: &Params) -> Expr {
    let n = p.int("period", 20);
    // 创 N 日新高幅度 = close - 前 N 日最高价（不含当日）。
    col("close") - col("high").shift(lit(1)).rolling_max(roll(n))
}

fn expr_low_break(p: &Params) -> Expr {
    let n = p.int("period", 20);
    // 创 N 日新低幅度 = 前 N 日最低价 - close（不含当日）。
    col("low").shift(lit(1)).rolling_min(roll(n)) - col("close")
}

fn expr_atr(p: &Params) -> Expr {
    let n = p.int("period", 14);
    let prev_close = col("close").shift(lit(1));
    // 真实波幅 = max(|H-L|, |H-C_prev|, |L-C_prev|)。
    //
    // ★ 这里**不能**用 `max_horizontal`：polars 0.49 的 facade 把
    //   `polars_lazy::prelude` 与 `polars_ops::prelude` 都 glob 进同一个
    //   prelude，两边都有 `max_horizontal` → 名字歧义、编译不过。
    //   逐层 when/then 取最大是等价的，也不依赖任何额外 feature。
    let range = (col("high") - col("low")).abs();
    let up_gap = (col("high") - prev_close.clone()).abs();
    let down_gap = (col("low") - prev_close).abs();
    let hi = when(range.clone().gt(up_gap.clone()))
        .then(range.clone())
        .otherwise(up_gap.clone());
    let tr = when(hi.clone().gt(down_gap.clone()))
        .then(hi)
        .otherwise(down_gap);
    tr.rolling_mean(roll(n))
}

fn expr_amount_ma(p: &Params) -> Expr {
    col("amount").rolling_mean(roll(p.int("period", 20)))
}

fn expr_volume_ma(p: &Params) -> Expr {
    col("volume").rolling_mean(roll(p.int("period", 20)))
}

// ---- 方案 §6.3 的新增因子 --------------------------------------------------

fn expr_volatility(p: &Params) -> Expr {
    // 20 日收益率标准差（百分数口径）。
    col("change_pct").rolling_std(roll(p.int("period", 20)))
}

fn expr_amp(p: &Params) -> Expr {
    // 20 日平均振幅（%）。
    let amp = safe_div(col("high") - col("low"), col("prev_close")) * lit(100.0);
    amp.rolling_mean(roll(p.int("period", 20)))
}

fn expr_atr_ratio(p: &Params) -> Expr {
    safe_div(expr_atr(p), col("close"))
}

fn expr_vwap_bias(_p: &Params) -> Expr {
    safe_div(col("close") - col("vwap"), col("vwap"))
}

fn expr_pos(p: &Params) -> Expr {
    // 60 日价格位置：(close - low) / (high - low)。
    let n = p.int("period", 60);
    let hh = col("high").rolling_max(roll(n));
    let ll = col("low").rolling_min(roll(n));
    safe_div(col("close") - ll.clone(), hh - ll)
}

fn expr_up_days(p: &Params) -> Expr {
    // 5 日上涨天数。
    (col("change_pct").gt(lit(0.0)))
        .cast(DataType::Float64)
        .rolling_sum(roll(p.int("period", 5)))
}

fn expr_gap_up(_p: &Params) -> Expr {
    // 跳空高开幅度（%）。
    safe_div(col("open") - col("prev_close"), col("prev_close")) * lit(100.0)
}

fn expr_limit_up_count(p: &Params) -> Expr {
    // 20 日涨停次数。
    col("limit_up")
        .cast(DataType::Float64)
        .rolling_sum(roll(p.int("period", 20)))
}

fn expr_illiq(p: &Params) -> Expr {
    // 20 日非流动性（Amihud 口径的简化版：|涨跌幅%| × 成交额）。
    (col("change_pct").abs() * col("amount")).rolling_mean(roll(p.int("period", 20)))
}

fn expr_log_amount(p: &Params) -> Expr {
    // 20 日成交额均值的对数。
    col("amount")
        .rolling_mean(roll(p.int("period", 20)))
        .log(std::f64::consts::E)
}

fn expr_turnover_z(p: &Params) -> Expr {
    // 换手率的时序 z 分（60 日）。
    let n = p.int("period", 60);
    let mean = col("turnover_pct").rolling_mean(roll(n));
    let std = col("turnover_pct").rolling_std(roll(n));
    safe_div(col("turnover_pct") - mean, std)
}

fn expr_log_float_mv(_p: &Params) -> Expr {
    // 反推流通市值：close × volume(手) × 100 / 换手率(%)，取对数。
    // 用**不复权价**（面板的 close 就是原始价）。
    let float_cap = safe_div(
        col("close") * col("volume") * lit(100.0),
        col("turnover_pct"),
    );
    float_cap.log(std::f64::consts::E)
}

fn expr_mom_accel(_p: &Params) -> Expr {
    // 因子叠因子：20 日动量 - 60 日动量（依赖已物化的两列）。
    col("momentum_20") - col("momentum_60")
}

// ---------------------------------------------------------------------------
// 预热根数
// ---------------------------------------------------------------------------

fn warmup_1(_p: &Params) -> u16 {
    1
}
fn warmup_2(_p: &Params) -> u16 {
    2
}
fn warmup_5(_p: &Params) -> u16 {
    5
}
fn warmup_20(_p: &Params) -> u16 {
    20
}
fn warmup_26(_p: &Params) -> u16 {
    26
}
fn warmup_60(_p: &Params) -> u16 {
    60
}
fn warmup_period(p: &Params) -> u16 {
    p.int("period", 20) as u16
}
fn warmup_vol_ratio(p: &Params) -> u16 {
    p.int("long", 20) as u16
}
fn warmup_atr(p: &Params) -> u16 {
    p.int("period", 14) as u16 + 1
}
fn warmup_rsi(p: &Params) -> u16 {
    p.int("period", 14) as u16
}
fn warmup_kdj(p: &Params) -> u16 {
    (p.int("period", 9) + p.int("k_smooth", 3) + p.int("d_smooth", 3)) as u16
}

// ---------------------------------------------------------------------------
// 内置目录
// ---------------------------------------------------------------------------

/// The builtin catalog.
///
/// 31 个既有因子（`services/strategy/factors.rs` 的同名同口径）+ 方案 §6.3
/// 点名的新增因子。**基础 id 不带周期** —— 周期是实例的事（`rsi14` 是
/// `rsi` 的一个实例），这样目录里不会出现 40 个几乎一样的定义。
pub static BUILTINS: &[BuiltinDef] = &[
    // ---- 底层列（Base） ----
    BuiltinDef {
        id: "close",
        label: "收盘价",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Base,
        direction: FactorDirection::High,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_close,
    },
    BuiltinDef {
        id: "open",
        label: "开盘价",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Base,
        direction: FactorDirection::High,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["open"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_open,
    },
    BuiltinDef {
        id: "high",
        label: "最高价",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Base,
        direction: FactorDirection::High,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["high"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_high,
    },
    BuiltinDef {
        id: "low",
        label: "最低价",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Base,
        direction: FactorDirection::High,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["low"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_low,
    },
    BuiltinDef {
        id: "volume",
        label: "成交量",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Volume,
        pit: PitPolicy::None,
        params: &[],
        columns: &["volume"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_volume,
    },
    BuiltinDef {
        id: "amount",
        label: "成交额",
        group: FactorGroup::Liquidity,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Amount,
        pit: PitPolicy::None,
        params: &[],
        columns: &["amount"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_amount,
    },
    BuiltinDef {
        id: "turnover_pct",
        label: "换手率",
        group: FactorGroup::Liquidity,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[],
        columns: &["turnover_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_turnover,
    },
    BuiltinDef {
        id: "change_pct",
        label: "涨跌幅",
        group: FactorGroup::ReturnPattern,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[],
        columns: &["change_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_change_pct,
    },
    BuiltinDef {
        id: "prev_close",
        label: "前收盘价",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["prev_close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_prev_close,
    },
    BuiltinDef {
        id: "vwap",
        label: "成交均价",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["vwap"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_vwap,
    },
    BuiltinDef {
        id: "pe_ttm",
        label: "市盈率 TTM",
        group: FactorGroup::Fundamental,
        kind: FactorKind::Base,
        direction: FactorDirection::Low,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::Announce,
        params: &[],
        columns: &["pe_ttm"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_pe_ttm,
    },
    BuiltinDef {
        id: "pb",
        label: "市净率",
        group: FactorGroup::Fundamental,
        kind: FactorKind::Base,
        direction: FactorDirection::Low,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::Announce,
        params: &[],
        columns: &["pb"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_pb,
    },
    BuiltinDef {
        id: "market_cap",
        label: "总市值",
        group: FactorGroup::Size,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Amount,
        pit: PitPolicy::Announce,
        params: &[],
        columns: &["market_cap"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_market_cap,
    },
    BuiltinDef {
        id: "float_cap",
        label: "流通市值",
        group: FactorGroup::Size,
        kind: FactorKind::Base,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Amount,
        pit: PitPolicy::Announce,
        params: &[],
        columns: &["float_cap"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_float_cap,
    },
    BuiltinDef {
        id: "consecutive_limit_ups",
        label: "连板数",
        group: FactorGroup::LimitUpGenetics,
        kind: FactorKind::Base,
        direction: FactorDirection::High,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[],
        columns: &["consecutive_limit_ups"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_consecutive_limit_ups,
    },
];

/// The virtual (computed) half of the catalog.
pub static VIRTUALS: &[BuiltinDef] = &[
    BuiltinDef {
        id: "ma",
        label: "均线",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_ma,
    },
    BuiltinDef {
        id: "ema",
        label: "指数均线",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_ema,
    },
    BuiltinDef {
        id: "ma_bias",
        label: "均线乖离率",
        group: FactorGroup::MaBias,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_ma_bias,
    },
    BuiltinDef {
        id: "momentum",
        label: "N 日动量",
        group: FactorGroup::Momentum,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_momentum,
    },
    BuiltinDef {
        id: "rsi",
        label: "RSI",
        group: FactorGroup::Oscillator,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[("period", 14.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_rsi,
        build: expr_rsi,
    },
    BuiltinDef {
        id: "macd_diff",
        label: "MACD DIF",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_26,
        build: expr_macd_diff,
    },
    BuiltinDef {
        id: "macd_dea",
        label: "MACD DEA",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_26,
        build: expr_macd_dea,
    },
    BuiltinDef {
        id: "macd_hist",
        label: "MACD 柱",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_26,
        build: expr_macd_hist,
    },
    BuiltinDef {
        id: "boll_pos",
        label: "布林带位置",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_boll_pos,
    },
    BuiltinDef {
        id: "boll_width",
        label: "布林带宽度",
        group: FactorGroup::Volatility,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_boll_width,
    },
    BuiltinDef {
        id: "kdj_k",
        label: "KDJ K",
        group: FactorGroup::Oscillator,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_kdj,
        build: expr_kdj_k,
    },
    BuiltinDef {
        id: "kdj_d",
        label: "KDJ D",
        group: FactorGroup::Oscillator,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_kdj,
        build: expr_kdj_d,
    },
    BuiltinDef {
        id: "kdj_j",
        label: "KDJ J",
        group: FactorGroup::Oscillator,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_kdj,
        build: expr_kdj_j,
    },
    BuiltinDef {
        id: "vol_ratio",
        label: "量比",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("short", 5.0), ("long", 20.0)],
        columns: &["volume"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_vol_ratio,
        build: expr_vol_ratio,
    },
    BuiltinDef {
        id: "high_break",
        label: "创 N 日新高幅度",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["high", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_high_break,
    },
    BuiltinDef {
        id: "low_break",
        label: "创 N 日新低幅度",
        group: FactorGroup::Trend,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Low,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_low_break,
    },
    BuiltinDef {
        id: "atr",
        label: "ATR",
        group: FactorGroup::Volatility,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Price,
        pit: PitPolicy::None,
        params: &[("period", 14.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_atr,
        build: expr_atr,
    },
    BuiltinDef {
        id: "amount_ma",
        label: "成交额均线",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Amount,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["amount"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_amount_ma,
    },
    BuiltinDef {
        id: "volume_ma",
        label: "成交量均线",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Volume,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["volume"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_volume_ma,
    },
    // ---- 方案 §6.3 点名的新增因子 ----
    BuiltinDef {
        id: "volatility",
        label: "N 日波动率",
        group: FactorGroup::Volatility,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Low,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["change_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_volatility,
    },
    BuiltinDef {
        id: "amp",
        label: "N 日平均振幅",
        group: FactorGroup::Volatility,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["high", "low", "prev_close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_period,
        build: expr_amp,
    },
    BuiltinDef {
        id: "atr_ratio",
        label: "ATR 占价格比",
        group: FactorGroup::Volatility,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 14.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_atr,
        build: expr_atr_ratio,
    },
    BuiltinDef {
        id: "vwap_bias",
        label: "均价乖离",
        group: FactorGroup::VolumePrice,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close", "vwap"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_vwap_bias,
    },
    BuiltinDef {
        id: "pos",
        label: "N 日价格位置",
        group: FactorGroup::PricePosition,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[("period", 60.0)],
        columns: &["high", "low", "close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_60,
        build: expr_pos,
    },
    BuiltinDef {
        id: "up_days",
        label: "N 日上涨天数",
        group: FactorGroup::ReturnPattern,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 5.0)],
        columns: &["change_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_5,
        build: expr_up_days,
    },
    BuiltinDef {
        id: "gap_up",
        label: "跳空高开",
        group: FactorGroup::ReturnPattern,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::Percent,
        pit: PitPolicy::None,
        params: &[],
        columns: &["open", "prev_close"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_2,
        build: expr_gap_up,
    },
    BuiltinDef {
        id: "limit_up_count",
        label: "N 日涨停次数",
        group: FactorGroup::LimitUpGenetics,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["limit_up"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_20,
        build: expr_limit_up_count,
    },
    BuiltinDef {
        id: "illiq",
        label: "N 日非流动性",
        group: FactorGroup::Liquidity,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Low,
        unit: FactorUnit::Amount,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["change_pct", "amount"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_20,
        build: expr_illiq,
    },
    BuiltinDef {
        id: "log_amount",
        label: "N 日成交额对数",
        group: FactorGroup::Liquidity,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 20.0)],
        columns: &["amount"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_20,
        build: expr_log_amount,
    },
    BuiltinDef {
        id: "turnover_z",
        label: "换手率 z 分",
        group: FactorGroup::Liquidity,
        kind: FactorKind::Virtual,
        direction: FactorDirection::Unknown,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[("period", 60.0)],
        columns: &["turnover_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_60,
        build: expr_turnover_z,
    },
    BuiltinDef {
        id: "log_float_mv",
        label: "流通市值对数",
        group: FactorGroup::Size,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::None,
        pit: PitPolicy::None,
        params: &[],
        columns: &["close", "volume", "turnover_pct"],
        factor_deps: &[],
        scope: FactorScope::BySymbol,
        warmup: warmup_1,
        build: expr_log_float_mv,
    },
    BuiltinDef {
        id: "mom_accel",
        label: "动量加速度",
        group: FactorGroup::Momentum,
        kind: FactorKind::Virtual,
        direction: FactorDirection::High,
        unit: FactorUnit::Ratio,
        pit: PitPolicy::None,
        params: &[],
        columns: &[],
        factor_deps: &["momentum_20", "momentum_60"],
        scope: FactorScope::BySymbol,
        warmup: warmup_60,
        build: expr_mom_accel,
    },
];

/// 可直接引用的因子实例（基础 id + 固定参数）。
///
/// 目录里展示的是**实例**：用户看到的因子叫 `rsi14`，不是 `rsi` +
/// 「周期=14」的表单。既有 8 个内置策略引用的 id（`momentum20` / `rsi14` /
/// `ma20` / `vol_ratio_5_20` …）都在这张表里，M4 迁移时不用改策略。
pub static INSTANCES: &[Instance] = &[
    // 均线
    Instance {
        id: "ma5",
        base: "ma",
        params: &[("period", 5.0)],
    },
    Instance {
        id: "ma10",
        base: "ma",
        params: &[("period", 10.0)],
    },
    Instance {
        id: "ma20",
        base: "ma",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "ma30",
        base: "ma",
        params: &[("period", 30.0)],
    },
    Instance {
        id: "ma60",
        base: "ma",
        params: &[("period", 60.0)],
    },
    Instance {
        id: "ema20",
        base: "ema",
        params: &[("period", 20.0)],
    },
    // 均线乖离
    Instance {
        id: "ma_bias5",
        base: "ma_bias",
        params: &[("period", 5.0)],
    },
    Instance {
        id: "ma_bias10",
        base: "ma_bias",
        params: &[("period", 10.0)],
    },
    Instance {
        id: "ma_bias20",
        base: "ma_bias",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "ma_bias30",
        base: "ma_bias",
        params: &[("period", 30.0)],
    },
    Instance {
        id: "ma_bias60",
        base: "ma_bias",
        params: &[("period", 60.0)],
    },
    // 动量
    Instance {
        id: "momentum5",
        base: "momentum",
        params: &[("period", 5.0)],
    },
    Instance {
        id: "momentum10",
        base: "momentum",
        params: &[("period", 10.0)],
    },
    Instance {
        id: "momentum20",
        base: "momentum",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "momentum30",
        base: "momentum",
        params: &[("period", 30.0)],
    },
    Instance {
        id: "momentum60",
        base: "momentum",
        params: &[("period", 60.0)],
    },
    Instance {
        id: "mom_accel_20_60",
        base: "mom_accel",
        params: &[],
    },
    // 超买超卖
    Instance {
        id: "rsi6",
        base: "rsi",
        params: &[("period", 6.0)],
    },
    Instance {
        id: "rsi12",
        base: "rsi",
        params: &[("period", 12.0)],
    },
    Instance {
        id: "rsi14",
        base: "rsi",
        params: &[("period", 14.0)],
    },
    Instance {
        id: "rsi24",
        base: "rsi",
        params: &[("period", 24.0)],
    },
    Instance {
        id: "kdj_k",
        base: "kdj_k",
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
    },
    Instance {
        id: "kdj_d",
        base: "kdj_d",
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
    },
    Instance {
        id: "kdj_j",
        base: "kdj_j",
        params: &[("period", 9.0), ("k_smooth", 3.0), ("d_smooth", 3.0)],
    },
    // 趋势
    Instance {
        id: "macd_diff",
        base: "macd_diff",
        params: &[],
    },
    Instance {
        id: "macd_dea",
        base: "macd_dea",
        params: &[],
    },
    Instance {
        id: "macd_hist",
        base: "macd_hist",
        params: &[],
    },
    Instance {
        id: "boll_pos20",
        base: "boll_pos",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "boll_width20",
        base: "boll_width",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "high_break20",
        base: "high_break",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "low_break20",
        base: "low_break",
        params: &[("period", 20.0)],
    },
    // 波动率
    Instance {
        id: "atr14",
        base: "atr",
        params: &[("period", 14.0)],
    },
    Instance {
        id: "atr_ratio14",
        base: "atr_ratio",
        params: &[("period", 14.0)],
    },
    Instance {
        id: "volatility_20d",
        base: "volatility",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "amp_20d",
        base: "amp",
        params: &[("period", 20.0)],
    },
    // 量价
    Instance {
        id: "vol_ratio_5_20",
        base: "vol_ratio",
        params: &[("short", 5.0), ("long", 20.0)],
    },
    Instance {
        id: "amount_ma20",
        base: "amount_ma",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "volume_ma20",
        base: "volume_ma",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "vwap_bias",
        base: "vwap_bias",
        params: &[],
    },
    // 价格位置
    Instance {
        id: "pos_60d",
        base: "pos",
        params: &[("period", 60.0)],
    },
    // 收益形态
    Instance {
        id: "up_days_5d",
        base: "up_days",
        params: &[("period", 5.0)],
    },
    Instance {
        id: "gap_up",
        base: "gap_up",
        params: &[],
    },
    Instance {
        id: "limit_up_count_20d",
        base: "limit_up_count",
        params: &[("period", 20.0)],
    },
    // 流动性
    Instance {
        id: "illiq_20d",
        base: "illiq",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "log_amount_20d",
        base: "log_amount",
        params: &[("period", 20.0)],
    },
    Instance {
        id: "turnover_z_60d",
        base: "turnover_z",
        params: &[("period", 60.0)],
    },
    // 规模
    Instance {
        id: "log_float_mv",
        base: "log_float_mv",
        params: &[],
    },
];

/// Every builtin definition — the base columns plus the virtual factors.
pub fn all_defs() -> impl Iterator<Item = &'static BuiltinDef> {
    BUILTINS.iter().chain(VIRTUALS.iter())
}

/// Look up a base definition.
pub fn def(id: &str) -> Option<&'static BuiltinDef> {
    all_defs().find(|d| d.id == id)
}

/// 一个解析后的因子。
#[derive(Debug, Clone)]
pub struct ResolvedFactor {
    /// 基础定义。
    pub def: &'static BuiltinDef,
    /// 生效参数（默认值 + 显式覆盖）。
    pub params: Params,
    /// 调用方请求的 id（实例 id）。
    pub id: String,
}

impl ResolvedFactor {
    /// The expression over the long panel.
    pub fn expr(&self) -> Expr {
        (self.def.build)(&self.params)
    }

    /// The evaluation scope.
    pub fn scope(&self) -> FactorScope {
        self.def.scope
    }

    /// The warm-up length in bars.
    pub fn warmup_bars(&self) -> u16 {
        (self.def.warmup)(&self.params)
    }

    /// The factor ids this one depends on.
    pub fn factor_deps(&self) -> Vec<String> {
        self.def.factor_deps.iter().map(|s| s.to_string()).collect()
    }
}

/// 注册表的**版本号** —— 内置因子目录改了就递增（方案 §6.7）。
///
/// ★ 缓存键里必须带上它：因子定义改了（公式、参数口径、依赖列），
///   而 id / version / 数据代次都没变 ⇒ 旧缓存会被复用 ⇒ **静默**
///   拿到旧口径的因子值。递增是唯一的失效手段（§6.7「用户因子状态变化
///   / 定义变更 → 注册表 revision 递增 → 键自然失效」）。
pub const REGISTRY_REVISION: &str = "r1";

/// 一个因子**递归依赖的底层列**（面板里的行情列，不是因子列）。
///
/// ★ 缓存键的依赖段**只能用这个**：
///   - 用「本次装载的全部列」⇒ 无关列一变，所有因子的缓存全废；
///   - 用「因子列」⇒ 因子列自己还没算出来，键算不出来。
pub fn dependency_columns(id: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![id.to_string()];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        let Some(resolved) = resolve(&current) else {
            continue;
        };
        for column in resolved.def.columns {
            out.insert((*column).to_string());
        }
        for dep in resolved.factor_deps() {
            stack.push(dep);
        }
    }
    out
}

/// 一个内置因子的**定义指纹** —— 缓存键的「公式」段。
///
/// ★ 口径写死：基础 id + **排序后**的参数 + 注册表版本。参数顺序不是
///   身份（`ma(close, 20)` 与 `ma(close, 20)` 只差参数顺序），但参数的
///   **取值**是 —— 键里必须能看出 `period=20` 与 `period=10` 的区别。
pub fn definition_fingerprint(id: &str) -> Option<String> {
    let resolved = resolve(id)?;
    let params: Vec<String> = resolved
        .params
        .as_map()
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    Some(format!(
        "reg={REGISTRY_REVISION}|def={}|params={}",
        resolved.def.id,
        params.join(",")
    ))
}

/// Resolve a factor id.
///
/// 三种写法都认（既有 8 个内置策略用的就是前两种）：
///
/// 1. 实例 id —— `rsi14` / `vol_ratio_5_20` / `mom_accel_20_60`；
/// 2. 紧凑后缀 —— `rsi14`（基础 id + 数字，单参数因子）；
/// 3. 下划线后缀 —— `rsi_14` / `rsi_14d` / `vol_ratio_5_20`（可多参数）。
pub fn resolve(id: &str) -> Option<ResolvedFactor> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }

    // 1. 实例表。
    if let Some(inst) = INSTANCES.iter().find(|i| i.id == id) {
        let def = def(inst.base)?;
        return Some(ResolvedFactor {
            def,
            params: merged_params(def, inst.params),
            id: id.to_string(),
        });
    }

    // 2. 基础 id 本身（`ma` / `vol_ratio` / `high_break`）→ 默认参数。
    if let Some(d) = def(id) {
        return Some(ResolvedFactor {
            def: d,
            params: merged_params(d, &[]),
            id: id.to_string(),
        });
    }

    // 3. 基础 id + 数字后缀。
    for d in all_defs() {
        if d.params.is_empty() {
            continue;
        }
        let Some(values) = suffix_values(id, d) else {
            continue;
        };
        let mut params = Params::new();
        for (name, value) in d.params {
            params.values.insert((*name).to_string(), *value);
        }
        for (name, value) in d.params.iter().zip(values) {
            params.values.insert(name.0.to_string(), value);
        }
        return Some(ResolvedFactor {
            def: d,
            params,
            id: id.to_string(),
        });
    }
    None
}

/// The numeric suffix of an id, if it names a base factor with parameters.
fn suffix_values(id: &str, d: &BuiltinDef) -> Option<Vec<f64>> {
    // 紧凑写法：rsi14。
    if let Some(rest) = id.strip_prefix(d.id) {
        if d.params.len() == 1 && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return rest.parse::<f64>().ok().map(|v| vec![v]);
        }
    }
    // 下划线写法：rsi_14 / rsi_14d / vol_ratio_5_20。
    let prefix = format!("{}_", d.id);
    let rest = id.strip_prefix(&prefix)?;
    let tokens: Vec<&str> = rest.split('_').collect();
    if tokens.len() != d.params.len() {
        return None;
    }
    let mut values = Vec::with_capacity(tokens.len());
    for token in tokens {
        let token = token.strip_suffix('d').unwrap_or(token);
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        values.push(token.parse::<f64>().ok()?);
    }
    Some(values)
}

/// The definition's defaults, overridden by the explicit values.
fn merged_params(d: &BuiltinDef, explicit: &[(&str, f64)]) -> Params {
    let mut params = Params::new();
    for (name, value) in d.params {
        params.values.insert((*name).to_string(), *value);
    }
    for (name, value) in explicit {
        params.values.insert((*name).to_string(), *value);
    }
    params
}

/// Build the spec of a factor id.
pub fn spec(id: &str) -> Result<FactorSpec, FactorError> {
    let resolved = resolve(id).ok_or_else(|| FactorError::Unknown { id: id.to_string() })?;
    let d = resolved.def;
    let mut dependencies: BTreeSet<String> = d.columns.iter().map(|s| s.to_string()).collect();
    dependencies.extend(d.factor_deps.iter().map(|s| s.to_string()));

    let mut params = BTreeMap::new();
    for (name, value) in resolved.params.as_map() {
        params.insert(name.clone(), *value);
    }

    Ok(FactorSpec {
        id: resolved.id.clone(),
        label: d.label.to_string(),
        group: d.group,
        kind: d.kind,
        dtype: FactorDType::Number,
        version: 1,
        formula: Formula::Builtin {
            key: d.id.to_string(),
            params,
        },
        dependencies,
        direction: d.direction,
        unit: d.unit,
        warmup_bars: resolved.warmup_bars(),
        pit: d.pit,
        asset_types: [AssetType::Stock].into_iter().collect(),
        status: super::spec::FactorStatus::Active,
        tags: vec![d.group.label().to_string()],
    })
}

/// The catalog — the base columns plus every instance.
pub fn catalog() -> Vec<FactorSpec> {
    let mut out: Vec<FactorSpec> = Vec::new();
    for d in BUILTINS.iter() {
        if let Ok(s) = spec(d.id) {
            out.push(s);
        }
    }
    for inst in INSTANCES.iter() {
        if let Ok(s) = spec(inst.id) {
            out.push(s);
        }
    }
    out
}

/// One evaluation pass — the factors that can be computed together.
#[derive(Debug, Clone)]
pub struct PlanPass {
    /// The grouping key of this pass.
    pub scope: FactorScope,
    /// The factor ids computed in this pass (in order).
    pub factors: Vec<String>,
}

/// The evaluation plan for a set of requested factors.
#[derive(Debug, Clone)]
pub struct EvalPlan {
    /// Every factor to compute, in dependency order.
    pub order: Vec<String>,
    /// The passes, in execution order.
    pub passes: Vec<PlanPass>,
}

/// Build the evaluation plan.
///
/// 依赖闭包 → 拓扑排序 → 分层。**成环直接拒绝**（fail-closed）：环上的
/// 因子谁也等不到谁，与其算出半个数字，不如报错。
pub fn plan(ids: &[String]) -> Result<EvalPlan, FactorError> {
    // 1. 依赖闭包。
    let mut needed: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = ids.to_vec();
    while let Some(id) = stack.pop() {
        if !needed.insert(id.clone()) {
            continue;
        }
        let resolved = resolve(&id).ok_or_else(|| FactorError::Unknown { id: id.clone() })?;
        for dep in resolved.factor_deps() {
            if !needed.contains(&dep) {
                stack.push(dep);
            }
        }
    }

    // 2. 拓扑排序（Kahn）。
    let mut indegree: BTreeMap<String, usize> = needed.iter().map(|id| (id.clone(), 0)).collect();
    let mut outgoing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in &needed {
        let resolved = resolve(id).ok_or_else(|| FactorError::Unknown { id: id.clone() })?;
        for dep in resolved.factor_deps() {
            if !needed.contains(&dep) {
                continue;
            }
            *indegree.get_mut(id).expect("id in the set") += 1;
            outgoing.entry(dep).or_default().push(id.clone());
        }
    }

    let mut ready: Vec<String> = indegree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    ready.sort();
    let mut order: Vec<String> = Vec::with_capacity(needed.len());
    while let Some(id) = ready.first().cloned() {
        ready.remove(0);
        order.push(id.clone());
        if let Some(next) = outgoing.get(&id) {
            let mut newly_ready = Vec::new();
            for n in next {
                let deg = indegree.get_mut(n).expect("id in the set");
                *deg -= 1;
                if *deg == 0 {
                    newly_ready.push(n.clone());
                }
            }
            newly_ready.sort();
            ready.extend(newly_ready);
        }
    }

    if order.len() != needed.len() {
        let cyclic: Vec<String> = needed
            .iter()
            .filter(|id| !order.contains(id))
            .cloned()
            .collect();
        return Err(FactorError::Cyclic { ids: cyclic });
    }

    // 3. 分层：层级 = 最长依赖路径。同一层、同一 scope 的因子可以一趟算完。
    let mut level: BTreeMap<String, usize> = BTreeMap::new();
    for id in &order {
        let resolved = resolve(id).ok_or_else(|| FactorError::Unknown { id: id.clone() })?;
        let own = resolved
            .factor_deps()
            .iter()
            .filter_map(|d| level.get(d).copied())
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        level.insert(id.clone(), own);
    }

    let mut passes: Vec<PlanPass> = Vec::new();
    let mut by_level: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for id in &order {
        by_level.entry(level[id]).or_default().push(id.clone());
    }
    for (_, ids) in by_level {
        let mut by_scope: BTreeMap<u8, Vec<String>> = BTreeMap::new();
        for id in ids {
            let scope = resolve(&id)
                .map(|r| r.scope())
                .unwrap_or(FactorScope::BySymbol);
            let key = match scope {
                FactorScope::BySymbol => 0u8,
                FactorScope::ByDate => 1u8,
            };
            by_scope.entry(key).or_default().push(id);
        }
        for (key, factors) in by_scope {
            passes.push(PlanPass {
                scope: if key == 0 {
                    FactorScope::BySymbol
                } else {
                    FactorScope::ByDate
                },
                factors,
            });
        }
    }

    Ok(EvalPlan { order, passes })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ★ 缓存键的依赖段必须是**递归的底层列**（行情列），不是因子列 ——
    ///   因子叠因子（`mom_accel_20_60` → `momentum_20/60`）时，直接依赖是
    ///   因子列，而因子列**还没算出来**，键就算不出来。
    #[test]
    fn the_dependency_columns_reach_the_bottom_columns() {
        // 直接依赖行情列的因子。
        assert_eq!(
            dependency_columns("ma3"),
            BTreeSet::from(["close".to_string()])
        );
        // 因子叠因子 ⇒ 必须**递归**到行情列。
        assert_eq!(
            dependency_columns("mom_accel_20_60"),
            BTreeSet::from(["close".to_string()])
        );
        // 多列依赖。
        let atr = dependency_columns("atr14");
        assert!(atr.contains("high") && atr.contains("low") && atr.contains("close"));
    }

    /// ★ 定义指纹必须区分「不同的参数」与「不同的因子」—— 缓存键靠它
    ///   区分「改了口径」与「没改口径」。
    #[test]
    fn the_definition_fingerprint_follows_the_parameters() {
        let ma10 = definition_fingerprint("ma10").expect("ma10");
        let ma20 = definition_fingerprint("ma20").expect("ma20");
        assert_ne!(ma10, ma20);
        // 同一个因子 ⇒ 同一个指纹（可复算）。
        assert_eq!(ma10, definition_fingerprint("ma10").expect("ma10"));
        // 注册表版本进指纹（改了定义就换指纹）。
        assert!(ma10.contains(REGISTRY_REVISION));
    }

    #[test]
    fn the_three_id_spellings_resolve_to_the_same_factor() {
        for id in ["rsi14", "rsi_14", "rsi_14d"] {
            let r = resolve(id).unwrap_or_else(|| panic!("{id} did not resolve"));
            assert_eq!(r.def.id, "rsi");
            assert_eq!(r.params.get("period", 0.0), 14.0);
        }
    }

    #[test]
    fn multi_parameter_factors_resolve_from_their_suffix() {
        let r = resolve("vol_ratio_5_20").unwrap();
        assert_eq!(r.def.id, "vol_ratio");
        assert_eq!(r.params.get("short", 0.0), 5.0);
        assert_eq!(r.params.get("long", 0.0), 20.0);
    }

    #[test]
    fn unknown_ids_do_not_resolve() {
        assert!(resolve("no_such_factor").is_none());
        assert!(resolve("").is_none());
        assert!(resolve("rsi_14_99").is_none());
    }

    #[test]
    fn every_factor_the_builtin_strategies_use_is_known() {
        // 8 个内置策略引用的 id —— 迁到新注册表时**一个都不能少**。
        for id in [
            "boll_pos",
            "boll_width",
            "change_pct",
            "close",
            "high_break",
            "low_break",
            "ma",
            "ma20",
            "macd_diff",
            "macd_hist",
            "momentum20",
            "pb",
            "pe_ttm",
            "rsi14",
            "vol_ratio",
            "vol_ratio_5_20",
            "atr14",
        ] {
            assert!(resolve(id).is_some(), "{id} must resolve");
        }
    }

    #[test]
    fn the_catalog_is_well_formed() {
        let catalog = catalog();
        assert!(catalog.len() >= 40, "catalog has {} entries", catalog.len());
        for spec in &catalog {
            assert!(
                crate::services::factor::spec::FactorSpec::is_valid_id(&spec.id),
                "bad id {}",
                spec.id
            );
            assert!(!spec.label.is_empty());
        }
    }

    #[test]
    fn the_plan_puts_dependencies_first() {
        let plan = plan(&["mom_accel_20_60".to_string()]).unwrap();
        let pos = |id: &str| plan.order.iter().position(|x| x == id).unwrap();
        assert!(pos("momentum_20") < pos("mom_accel_20_60"));
        assert!(pos("momentum_60") < pos("mom_accel_20_60"));
        // 依赖闭包里的因子也进了计划。
        assert!(plan.order.contains(&"momentum_20".to_string()));
        assert!(plan.order.contains(&"momentum_60".to_string()));
    }

    #[test]
    fn the_plan_rejects_unknown_factors() {
        let err = plan(&["no_such_factor".to_string()]).unwrap_err();
        assert_eq!(
            err,
            FactorError::Unknown {
                id: "no_such_factor".to_string()
            }
        );
    }

    #[test]
    fn a_factor_spec_carries_its_dependencies_and_warmup() {
        let spec = spec("rsi14").unwrap();
        assert_eq!(spec.id, "rsi14");
        assert!(spec.dependencies.contains("close"));
        assert!(spec.warmup_bars >= 14);
        assert_eq!(spec.direction, FactorDirection::Unknown);
        // 方向未知的因子不许进打分（§6.2 的硬约束）。
        let err = spec.direction;
        assert_eq!(err, FactorDirection::Unknown);
    }
}
