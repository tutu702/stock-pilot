//! 因子有效性检验（方案 §6.6）—— 在**长表面板**上算 IC / 分层 / 多空 / 换手。
//!
//! 这一层是**纯计算**：输入是一张已经物化好因子列的长表面板（`symbol / date /
//! <因子列> / close`），输出是一份 `FactorReport`。它不碰数据库、不碰缓存，
//! 因此可以在 `cargo test --lib` 里用合成面板穷举。
//!
//! ## 口径（逐条对齐 §6.6 与 TSP `backtest/factor.py`）
//!
//! | 指标 | 口径 |
//! | :--- | :--- |
//! | Rank IC | 逐日**截面** Spearman：因子值与前向收益各自取秩（并列取均值）后求 Pearson 相关 |
//! | IC 剔除 | 截面里出现 `NaN` 或**全体同值**（秩无方差）时该日剔除，计入 `dropped_days` |
//! | IR / 胜率 | `ic_mean / ic_std(ddof=0)`；`mean(ic > 0)` |
//! | 分层桶 | tie-aware：`bucket = floor((rank_avg - 1) · n_groups / count) + 1`，clip 到 `[1, n_groups]` —— **等值不拆组** |
//! | 分组收益 | 每期组收益 = 成分股等权收益 − 往返成本（`2·commission + stamp_tax + 2·slippage`） |
//! | Sharpe 年化 | 按调仓频率取 `{Daily:252, Weekly:52, Monthly:12}` |
//! | 多空 | `(top − bottom)/2 − 成本`，标注 `portfolio_type: "theoretical_factor_spread"` + `executable_short: false` |
//! | 换手率 | 顶组相邻期权重半和 `Σ|Δw|/2` 的均值 |
//!
//! ★ **多空组合不可执行**（A 股个人不可融券做空）—— 报告里必须带
//!   `executable_short: false`，前端据此提示「理论多空」。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::stats;

/// 检验的配置（请求体 → 这里）。
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationConfig {
    /// 因子 id。
    pub factor_id: String,
    /// 因子版本（用户因子用定义版本号，内置目录恒为 1）。
    pub factor_version: u32,
    /// 资产类别。
    pub asset_type: String,
    /// 检验区间起（含）。
    pub start: NaiveDate,
    /// 检验区间止（含）。
    pub end: NaiveDate,
    /// 前向收益天数（1 / 3 / 5）。
    pub horizon: u32,
    /// 调仓频率。
    pub rebalance: Rebalance,
    /// 分层数（2..=10）。
    pub n_groups: u8,
    /// 组内权重方式。
    pub weighting: GroupWeighting,
    /// 成本模型。
    pub cost: CostModel,
}

/// 调仓频率。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rebalance {
    Daily,
    Weekly,
    Monthly,
}

impl Rebalance {
    /// 解析字符串（`daily` / `weekly` / `monthly`），非法值返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    /// 字符串形态（落库 / 响应体）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }

    /// Sharpe 年化系数 —— **必须与调仓频率匹配**。
    ///
    /// 月频收益乘 `√252` 会把 Sharpe 高估约 4.6 倍（TSP 的注释原文）。
    pub fn annualization(self) -> f64 {
        match self {
            Self::Daily => 252.0,
            Self::Weekly => 52.0,
            Self::Monthly => 12.0,
        }
    }

    /// 该调仓频率下的**调仓日**（区间内每期的第一天）。
    ///
    /// - `daily`：每个交易日都是调仓日。
    /// - `weekly`：每个自然周（ISO 周）的首个交易日。
    /// - `monthly`：每个自然月的首个交易日。
    pub fn rebalance_dates(self, dates: &[NaiveDate]) -> Vec<NaiveDate> {
        match self {
            Self::Daily => dates.to_vec(),
            Self::Weekly => {
                let mut seen = std::collections::BTreeSet::new();
                let mut out = Vec::new();
                for d in dates {
                    let iso = d.iso_week();
                    if seen.insert((iso.year(), iso.week())) {
                        out.push(*d);
                    }
                }
                out
            }
            Self::Monthly => {
                let mut seen = std::collections::BTreeSet::new();
                let mut out = Vec::new();
                for d in dates {
                    if seen.insert((d.year(), d.month())) {
                        out.push(*d);
                    }
                }
                out
            }
        }
    }
}

/// 组内权重方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupWeighting {
    /// 等权。
    Equal,
    /// 按因子强度加权（因子值离截面中位数越远权重越大）。
    Factor,
}

impl GroupWeighting {
    /// 解析字符串（`equal` / `factor`），非法值返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "equal" => Some(Self::Equal),
            "factor" => Some(Self::Factor),
            _ => None,
        }
    }

    /// 字符串形态（落库 / 响应体）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Factor => "factor",
        }
    }
}

/// 成本模型（比例，**不是**百分数 —— 见方案 §9.2）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CostModel {
    /// 佣金（单边）。
    pub commission: f64,
    /// 印花税（单边卖出）。
    pub stamp_tax: f64,
    /// 滑点（单边）。
    pub slippage: f64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            commission: 0.00025,
            stamp_tax: 0.001,
            slippage: 0.001,
        }
    }
}

impl CostModel {
    /// 一次**往返**的成本：`2·commission + stamp_tax + 2·slippage`。
    ///
    /// 口径与 TSP `factor.py:_round_trip_cost` 对齐。
    pub fn round_trip(&self) -> f64 {
        2.0 * self.commission + self.stamp_tax + 2.0 * self.slippage
    }
}

/// 检验用的一行长表数据。
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// 标的（裸 ticker）。
    pub symbol: String,
    /// 交易日。
    pub date: NaiveDate,
    /// 因子值（`None` = 缺失 / 预热期）。
    pub factor: Option<f64>,
    /// 收盘价（用于前向收益）。
    pub close: Option<f64>,
}

/// IC 统计（一个 horizon 下的汇总）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IcStats {
    /// IC 均值。
    pub mean: Option<f64>,
    /// IC 标准差（`ddof = 0`）。
    pub std: Option<f64>,
    /// 信息比 `mean / std`。
    pub ir: Option<f64>,
    /// 胜率 `mean(ic > 0)`。
    pub win_rate: Option<f64>,
    /// 有效交易日数。
    pub n_days: usize,
    /// 被剔除的交易日数。
    ///
    /// ★ **口径**：`n_days + dropped_days` = 面板里落在检验区间内的**全部**
    ///   交易日。剔除的原因有两类，都算「这一天没给出 IC」：
    ///   ① 截面里有 `NaN` / 因子值**全体同值** → 秩无方差 → 相关无定义；
    ///   ② 区间末尾的 `horizon` 天没有前向收益（结构性的，不是数据问题）。
    ///   ② 也计入是为了让账目对得上 —— 用户看到「180 个交易日里 175 天出了
    ///   IC、5 天没出」比看到「175」更知道发生了什么。
    pub dropped_days: usize,
    /// 逐日 IC 序列。
    pub series: Vec<IcPoint>,
}

/// 逐日 IC。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IcPoint {
    /// 交易日。
    pub date: NaiveDate,
    /// 截面 Rank IC。
    pub ic: f64,
}

/// 一条分组收益序列。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupSeries {
    /// 组号（1 = 因子值最低的一组）。
    pub group: u8,
    /// 该组每期的净收益（已扣往返成本）。
    pub returns: Vec<f64>,
    /// 该组每期的净值。
    pub nav: Vec<f64>,
}

/// 多空组合统计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LongShort {
    /// 每期净收益。
    pub returns: Vec<f64>,
    /// 每期净值。
    pub nav: Vec<f64>,
    /// 组合类型 —— 恒为 `theoretical_factor_spread`。
    pub portfolio_type: String,
    /// **恒为 `false`** —— A 股个人不可融券做空，这是理论组合。
    pub executable_short: bool,
    /// 总收益。
    pub total_return: f64,
    /// 年化收益。
    pub annual_return: f64,
    /// 最大回撤。
    pub max_drawdown: f64,
    /// 夏普（年化系数按调仓频率）。
    pub sharpe: f64,
    /// 胜率。
    pub win_rate: f64,
}

/// 显著性统计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Significance {
    /// Newey-West HAC t（`lag = 1`）。
    pub t_nw: Option<f64>,
    /// 朴素 t。
    pub t_naive: Option<f64>,
    /// 正态双侧 p 值（以 `t_nw` 为准，缺失时退回 `t_naive`）。
    pub p_value: Option<f64>,
    /// 批内 BH-FDR q 值 —— **单因子检验时为 `None`**（没有批就没有 FDR 校正）。
    pub q_value: Option<f64>,
    /// NW 滞后阶数 —— 恒为 1（方案 §6.6 冻结）。
    pub nw_lag: u32,
}

/// 检验结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// 有效：`|t_nw| ≥ 2` 且 `q ≤ 0.1`。
    Effective,
    /// 边缘：显著性达标但 FDR 未过，或反之。
    Weak,
    /// 无效。
    Ineffective,
}

/// 成本快照（写进报告，方便复现）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CostSnapshot {
    /// 佣金。
    pub commission: f64,
    /// 印花税。
    pub stamp_tax: f64,
    /// 滑点。
    pub slippage: f64,
    /// 往返成本。
    pub round_trip: f64,
}

impl From<CostModel> for CostSnapshot {
    fn from(c: CostModel) -> Self {
        Self {
            commission: c.commission,
            stamp_tax: c.stamp_tax,
            slippage: c.slippage,
            round_trip: c.round_trip(),
        }
    }
}

/// 一次检验的完整报告（落 `factor_reports.payload`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactorReport {
    /// 因子 id。
    pub factor_id: String,
    /// 因子版本。
    pub factor_version: u32,
    /// 资产类别。
    pub asset_type: String,
    /// 区间起。
    pub start: NaiveDate,
    /// 区间止。
    pub end: NaiveDate,
    /// 前向收益天数。
    pub horizon: u32,
    /// 调仓频率。
    pub rebalance: Rebalance,
    /// 分层数。
    pub n_groups: u8,
    /// 权重方式。
    pub weighting: GroupWeighting,
    /// IC 统计。
    pub ic: IcStats,
    /// 各组收益序列。
    pub groups: Vec<GroupSeries>,
    /// 多空组合（`n_groups < 2` 时为 `None`）。
    pub long_short: Option<LongShort>,
    /// 顶组换手率。
    pub turnover: Option<f64>,
    /// 显著性。
    pub significance: Significance,
    /// 结论。
    pub verdict: Verdict,
    /// 成本快照。
    pub cost: CostSnapshot,
    /// **必须写进 `limitations` 的口径说明**（方案 §6.6 末段）。
    pub limitations: Vec<String>,
    /// 中性化 IC —— **恒为 `None`**（本轮不实现中性化，字段只预留，见 §6.6）。
    pub ic_neutralized: Option<f64>,
}

/// 跑一次检验。
///
/// `samples` 是**已经物化好因子列**的长表面板（`symbol / date / factor / close`），
/// 顺序不限（内部会按 `symbol` + `date` 排序）。
pub fn validate(config: &ValidationConfig, samples: &[Sample]) -> FactorReport {
    let sorted = sort_samples(samples);
    let by_symbol = group_by_symbol(&sorted);
    let dates = distinct_dates(&sorted);
    let rebalance_dates = config.rebalance.rebalance_dates(&dates);

    // 收盘价：symbol → (date → close)。**按精确日期查**，停牌日就是缺价。
    let closes: BTreeMap<&str, BTreeMap<NaiveDate, f64>> = by_symbol
        .iter()
        .map(|(&sym, rows)| {
            let series: BTreeMap<NaiveDate, f64> = rows
                .iter()
                .filter_map(|r| r.close.filter(|c| *c > 0.0).map(|c| (r.date, c)))
                .collect();
            (sym, series)
        })
        .collect();

    let axis = DateAxis::new(dates.clone());
    let ic = compute_ic(config, &sorted, &closes, &axis);
    let (groups, long_short, turnover) = compute_groups(config, &sorted, &closes, &rebalance_dates);

    let significance = compute_significance(&ic.series.iter().map(|p| p.ic).collect::<Vec<_>>());
    let verdict = judge(&significance);

    FactorReport {
        factor_id: config.factor_id.clone(),
        factor_version: config.factor_version,
        asset_type: config.asset_type.clone(),
        start: config.start,
        end: config.end,
        horizon: config.horizon,
        rebalance: config.rebalance,
        n_groups: config.n_groups,
        weighting: config.weighting,
        ic,
        groups,
        long_short,
        turnover,
        significance,
        verdict,
        cost: config.cost.into(),
        limitations: limitations(config),
        ic_neutralized: None,
    }
}

/// 报告里**必须**写明的口径限制（方案 §6.6）。
fn limitations(config: &ValidationConfig) -> Vec<String> {
    let mut out = Vec::new();
    // NW 滞后固定 1 —— horizon > 1 时该 t 值偏乐观。
    out.push("nw_lag: 1 (horizon > 1 时 lag=1 低估标准误 -> t 值偏乐观)".to_string());
    out.push(format!("horizon: {} (前向收益天数)", config.horizon));
    if config.n_groups >= 2 {
        out.push("executable_short: false (A 股个人不可融券做空, 多空为理论组合)".to_string());
    }
    out
}

/// 按 `symbol` + `date` 排序（升序）。
fn sort_samples(samples: &[Sample]) -> Vec<Sample> {
    let mut out = samples.to_vec();
    out.sort_by(|a, b| a.symbol.cmp(&b.symbol).then(a.date.cmp(&b.date)));
    out
}

/// 按 symbol 分组（保持排序后的顺序）。
fn group_by_symbol(samples: &[Sample]) -> BTreeMap<&str, Vec<&Sample>> {
    let mut out: BTreeMap<&str, Vec<&Sample>> = BTreeMap::new();
    for s in samples {
        out.entry(s.symbol.as_str()).or_default().push(s);
    }
    out
}

/// 全部交易日（升序、去重）—— **市场日期轴**。
fn distinct_dates(samples: &[Sample]) -> Vec<NaiveDate> {
    let mut set = BTreeSet::new();
    for s in samples {
        set.insert(s.date);
    }
    set.into_iter().collect()
}

/// 市场日期轴 —— 前向收益与调仓期收益都按**它**定位目标日。
///
/// ★ 为什么不能按「每只票自己的第 N 根 bar」算（那是初版写错的）：
///   停牌股在自己的序列里第 N 根 bar 落在**更晚的日历日**上，于是
///   「3 日前向收益」悄悄变成了「5 日前向收益」。TSP 的口径是
///   `all_dates[:-h]` → `all_dates[h:]` 的**日期映射**，停牌 → 缺价 →
///   该样本作废（而不是换一个更远的日期）。这里对齐 TSP。
struct DateAxis {
    dates: Vec<NaiveDate>,
    index: BTreeMap<NaiveDate, usize>,
}

impl DateAxis {
    fn new(dates: Vec<NaiveDate>) -> Self {
        let index = dates.iter().enumerate().map(|(i, d)| (*d, i)).collect();
        Self { dates, index }
    }

    /// 目标日在轴上的位置（`date` 往后第 `horizon` 个**交易日**）。
    fn offset(&self, date: NaiveDate, horizon: usize) -> Option<usize> {
        let i = *self.index.get(&date)?;
        let target = i.checked_add(horizon)?;
        if target >= self.dates.len() {
            return None;
        }
        Some(target)
    }

    /// 目标日。
    fn target_date(&self, date: NaiveDate, horizon: usize) -> Option<NaiveDate> {
        Some(self.dates[self.offset(date, horizon)?])
    }
}

/// 逐日截面 Rank IC。
fn compute_ic(
    config: &ValidationConfig,
    samples: &[Sample],
    closes: &BTreeMap<&str, BTreeMap<NaiveDate, f64>>,
    axis: &DateAxis,
) -> IcStats {
    // 按日期收集当日的 (factor, forward_return) 对。
    //
    // ★ **当天出现过但一个有效样本都没有的日子也要计入 `dropped_days`** ——
    //   否则「整截面缺失」会静默消失，看板上的天数对不上（§6.6 的口径是
    //   「NaN 或全同值截面剔除（计入 dropped_days）」）。
    let mut by_date: BTreeMap<NaiveDate, Vec<(f64, f64)>> = BTreeMap::new();
    let mut seen_dates: BTreeSet<NaiveDate> = BTreeSet::new();
    for s in samples {
        if s.date < config.start || s.date > config.end {
            continue;
        }
        seen_dates.insert(s.date);
        let Some(factor) = s.factor.filter(|v| v.is_finite()) else {
            continue;
        };
        let Some(fwd) = forward_return(closes, axis, s.symbol.as_str(), s.date, config.horizon)
        else {
            continue;
        };
        by_date.entry(s.date).or_default().push((factor, fwd));
    }

    let mut series = Vec::new();
    let mut dropped_days = 0usize;
    for date in seen_dates {
        let pairs = by_date.get(&date).cloned().unwrap_or_default();
        // 截面太小（< 2 个有效样本）→ 秩无定义。
        if pairs.len() < 2 {
            dropped_days += 1;
            continue;
        }
        match spearman(&pairs) {
            Some(ic) if ic.is_finite() => series.push(IcPoint { date, ic }),
            // 全同值 → 秩方差为 0 → 相关无定义 → 剔除该日。
            _ => dropped_days += 1,
        }
    }

    let values: Vec<f64> = series.iter().map(|p| p.ic).collect();
    let mean = stats::mean(&values);
    let std = stats::std_ddof0(&values);
    let ir = match (mean, std) {
        (Some(m), Some(s)) if s > 1e-12 => Some(m / s),
        _ => None,
    };

    IcStats {
        mean,
        std,
        ir,
        win_rate: stats::win_rate(&values),
        n_days: values.len(),
        dropped_days,
        series,
    }
}

/// 前向收益：`close[t + horizon] / close[t] - 1`。
///
/// `t + horizon` 是**市场日期轴**上往后第 `horizon` 个交易日（不是日历天，
/// 也不是该股自己的第 N 根 bar —— 见 [`DateAxis`] 的说明）。
/// 目标日缺价（停牌）→ `None`（该样本作废，不换更远的日期）。
fn forward_return(
    closes: &BTreeMap<&str, BTreeMap<NaiveDate, f64>>,
    axis: &DateAxis,
    symbol: &str,
    date: NaiveDate,
    horizon: u32,
) -> Option<f64> {
    let series = closes.get(symbol)?;
    let base = *series.get(&date)?;
    let target_date = axis.target_date(date, horizon as usize)?;
    let target = *series.get(&target_date)?;
    if base <= 0.0 {
        return None;
    }
    Some(target / base - 1.0)
}

/// 截面 Spearman：两侧各取**平均秩**（并列取均值）后求 Pearson 相关。
///
/// 口径对齐 TSP `factor.py:_calc_ic`：`pl.corr(rank(x), rank(y))`。
fn spearman(pairs: &[(f64, f64)]) -> Option<f64> {
    let xs: Vec<f64> = pairs.iter().map(|p| p.0).collect();
    let ys: Vec<f64> = pairs.iter().map(|p| p.1).collect();
    let rx = average_ranks(&xs);
    let ry = average_ranks(&ys);
    pearson(&rx, &ry)
}

/// 平均秩（1 起，并列取均值）。
fn average_ranks(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|a, b| {
        values[*a]
            .partial_cmp(&values[*b])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ranks = vec![0.0f64; n];
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j + 1 < n && values[idx[j + 1]] == values[idx[i]] {
            j += 1;
        }
        // 并列段 [i, j] 的平均秩（1 起）。
        let avg = ((i + j) as f64) / 2.0 + 1.0;
        for k in i..=j {
            ranks[idx[k]] = avg;
        }
        i = j + 1;
    }
    ranks
}

/// Pearson 相关系数（任一侧零方差 → `None`）。
fn pearson(xs: &[f64], ys: &[f64]) -> Option<f64> {
    if xs.len() != ys.len() || xs.len() < 2 {
        return None;
    }
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let mut sxy = 0.0;
    let mut sxx = 0.0;
    let mut syy = 0.0;
    for i in 0..xs.len() {
        let dx = xs[i] - mx;
        let dy = ys[i] - my;
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    if sxx <= 0.0 || syy <= 0.0 {
        return None;
    }
    Some(sxy / (sxx * syy).sqrt())
}

/// 分层 + 多空 + 换手。
fn compute_groups(
    config: &ValidationConfig,
    samples: &[Sample],
    closes: &BTreeMap<&str, BTreeMap<NaiveDate, f64>>,
    rebalance_dates: &[NaiveDate],
) -> (Vec<GroupSeries>, Option<LongShort>, Option<f64>) {
    if config.n_groups < 2 || rebalance_dates.is_empty() {
        return (Vec::new(), None, None);
    }

    // 每个调仓日 → 该日的成分股与桶。
    let mut per_date: BTreeMap<NaiveDate, Vec<BucketMember>> = BTreeMap::new();
    for rd in rebalance_dates {
        let members = bucket_members(config, samples, closes, *rd);
        if !members.is_empty() {
            per_date.insert(*rd, members);
        }
    }

    let mut group_returns: Vec<Vec<f64>> = vec![Vec::new(); config.n_groups as usize];
    let mut top_weights: Vec<Vec<(String, f64)>> = Vec::new();
    let mut period_returns: Vec<f64> = Vec::new();

    let dates: Vec<NaiveDate> = per_date.keys().copied().collect();
    for (i, rd) in dates.iter().enumerate() {
        let members = &per_date[rd];
        // 调仓日当天的收益 = 从该调仓日到**下一个调仓日**的收益；最后一期没有下一期 → 跳过。
        let Some(next) = dates.get(i + 1).copied() else {
            continue;
        };

        let mut sums = vec![0.0f64; config.n_groups as usize];
        let mut weights = vec![0.0f64; config.n_groups as usize];
        let mut top: Vec<(String, f64)> = Vec::new();
        let mut any = false;

        for m in members {
            let Some(ret) = period_return(closes, &m.symbol, *rd, next) else {
                continue;
            };
            any = true;
            let g = (m.bucket - 1) as usize;
            sums[g] += ret * m.weight;
            weights[g] += m.weight;
            if m.bucket == config.n_groups {
                top.push((m.symbol.clone(), m.weight));
            }
        }
        if !any {
            continue;
        }
        for g in 0..config.n_groups as usize {
            if weights[g] > 0.0 {
                group_returns[g].push(sums[g] / weights[g]);
            }
        }
        // 顶组权重归一化（换手率要用绝对权重）。
        let total: f64 = top.iter().map(|(_, w)| *w).sum();
        if total > 0.0 {
            top_weights.push(top.into_iter().map(|(s, w)| (s, w / total)).collect());
        }
        // 多空组合的每期收益。
        let bottom = group_returns[0].last().copied();
        let top_ret = group_returns[config.n_groups as usize - 1].last().copied();
        if let (Some(b), Some(t)) = (bottom, top_ret) {
            period_returns.push((t - b) / 2.0);
        }
    }

    // 扣往返成本。
    let round_trip = config.cost.round_trip();
    for g in group_returns.iter_mut() {
        for r in g.iter_mut() {
            *r -= round_trip;
        }
    }
    for r in period_returns.iter_mut() {
        *r -= round_trip;
    }

    let groups: Vec<GroupSeries> = group_returns
        .into_iter()
        .enumerate()
        .filter(|(_, r)| !r.is_empty())
        .map(|(i, returns)| GroupSeries {
            group: i as u8 + 1,
            nav: to_nav(&returns),
            returns,
        })
        .collect();

    let long_short = build_long_short(config, &period_returns);
    let turnover = compute_turnover(&top_weights);

    (groups, long_short, turnover)
}

/// 一个成分股（桶号 + 权重）。
struct BucketMember {
    symbol: String,
    bucket: u8,
    weight: f64,
}

/// 某个调仓日的分桶结果。
fn bucket_members(
    config: &ValidationConfig,
    samples: &[Sample],
    closes: &BTreeMap<&str, BTreeMap<NaiveDate, f64>>,
    rebalance_date: NaiveDate,
) -> Vec<BucketMember> {
    // 当日的 (factor, symbol) 对。
    let mut entries: Vec<(f64, &str)> = Vec::new();
    for s in samples {
        if s.date != rebalance_date {
            continue;
        }
        let Some(factor) = s.factor.filter(|v| v.is_finite()) else {
            continue;
        };
        // 该股在这个调仓日必须有价格，否则下一期收益无从谈起。
        let has_price = closes
            .get(s.symbol.as_str())
            .map(|series| series.contains_key(&rebalance_date))
            .unwrap_or(false);
        if !has_price {
            continue;
        }
        entries.push((factor, s.symbol.as_str()));
    }
    if entries.len() < config.n_groups as usize {
        // 样本不够分桶 → 该期不成立（不能为了凑数硬分）。
        return Vec::new();
    }

    let values: Vec<f64> = entries.iter().map(|(v, _)| *v).collect();
    let ranks = average_ranks(&values);
    let count = entries.len() as f64;
    let n_groups = config.n_groups as f64;

    entries
        .iter()
        .zip(ranks.iter())
        .map(|((_factor, symbol), rank)| {
            // tie-aware 分位桶：floor((rank-1)·G/count)+1 后 clip —— 等值不拆组。
            let raw = ((rank - 1.0) * n_groups / count).floor() + 1.0;
            let bucket = (raw as i64).clamp(1, config.n_groups as i64) as u8;
            let weight = match config.weighting {
                GroupWeighting::Equal => 1.0,
                // 因子强度：离截面中位秩越远权重越大（TSP 的 `_factor_strength`）。
                GroupWeighting::Factor => {
                    let strength = (rank - (count + 1.0) / 2.0).abs() + 0.5;
                    if strength > 0.0 {
                        strength
                    } else {
                        1.0
                    }
                }
            };
            BucketMember {
                symbol: (*symbol).to_string(),
                bucket,
                weight,
            }
        })
        .collect()
}

/// 调仓日到下一调仓日的收益（**精确日期**查价 —— 停牌 → 缺价 → 作废）。
fn period_return(
    closes: &BTreeMap<&str, BTreeMap<NaiveDate, f64>>,
    symbol: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Option<f64> {
    let series = closes.get(symbol)?;
    let base = *series.get(&from)?;
    let target = *series.get(&to)?;
    if base <= 0.0 {
        return None;
    }
    Some(target / base - 1.0)
}

/// 净值序列（起点 1.0）。
fn to_nav(returns: &[f64]) -> Vec<f64> {
    let mut nav = Vec::with_capacity(returns.len());
    let mut acc = 1.0f64;
    for r in returns {
        acc *= 1.0 + r;
        nav.push(acc);
    }
    nav
}

/// 多空组合统计。
fn build_long_short(config: &ValidationConfig, returns: &[f64]) -> Option<LongShort> {
    if returns.is_empty() {
        return None;
    }
    let nav = to_nav(returns);
    let last = nav.last().copied().unwrap_or(1.0);
    let total_return = last - 1.0;
    let years = period_years(config);
    let annual_return = if last > 0.0 && years > 0.0 {
        last.powf(1.0 / years) - 1.0
    } else {
        0.0
    };
    let max_drawdown = max_drawdown(&nav);
    let sharpe = sharpe(returns, config.rebalance.annualization());
    let win_rate = stats::win_rate(returns).unwrap_or(0.0);

    Some(LongShort {
        returns: returns.to_vec(),
        nav,
        portfolio_type: "theoretical_factor_spread".to_string(),
        executable_short: false,
        total_return,
        annual_return,
        max_drawdown,
        sharpe,
        win_rate,
    })
}

/// 区间年数（按自然日 / 365.25）。
fn period_years(config: &ValidationConfig) -> f64 {
    let days = (config.end - config.start).num_days().max(1) as f64;
    days / 365.25
}

/// 最大回撤（净值序列，起点按 1.0 计）。
fn max_drawdown(nav: &[f64]) -> f64 {
    let mut peak = 1.0f64;
    let mut worst = 0.0f64;
    for v in nav {
        peak = peak.max(*v);
        if peak > 0.0 {
            worst = worst.min((*v - peak) / peak);
        }
    }
    worst
}

/// 夏普（`ddof = 1` 样本标准差 × 年化系数平方根）。
fn sharpe(returns: &[f64], ann: f64) -> f64 {
    let n = returns.len();
    if n < 2 {
        return 0.0;
    }
    let mean = returns.iter().sum::<f64>() / n as f64;
    let var = returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n as f64 - 1.0);
    let std = var.sqrt();
    if std <= 1e-12 {
        return 0.0;
    }
    mean / std * ann.sqrt()
}

/// 顶组换手率：相邻期权重半和 `Σ|Δw|/2` 的均值。
fn compute_turnover(top_weights: &[Vec<(String, f64)>]) -> Option<f64> {
    if top_weights.len() < 2 {
        return Some(0.0);
    }
    let mut total = 0.0f64;
    let mut count = 0usize;
    for pair in top_weights.windows(2) {
        let prev = &pair[0];
        let cur = &pair[1];
        let prev_map: BTreeMap<&str, f64> = prev.iter().map(|(s, w)| (s.as_str(), *w)).collect();
        let cur_map: BTreeMap<&str, f64> = cur.iter().map(|(s, w)| (s.as_str(), *w)).collect();
        let mut symbols: Vec<&str> = prev_map.keys().copied().collect();
        for k in cur_map.keys() {
            if !prev_map.contains_key(k) {
                symbols.push(k);
            }
        }
        let mut half_sum = 0.0f64;
        for s in symbols {
            let a = prev_map.get(s).copied().unwrap_or(0.0);
            let b = cur_map.get(s).copied().unwrap_or(0.0);
            half_sum += (b - a).abs();
        }
        total += half_sum / 2.0;
        count += 1;
    }
    if count == 0 {
        return Some(0.0);
    }
    Some(total / count as f64)
}

/// 显著性统计（NW lag = 1 —— 方案 §6.6 冻结）。
fn compute_significance(ic_values: &[f64]) -> Significance {
    let nw = stats::newey_west_t(ic_values, 1);
    let t_nw = nw.map(|(t, _, _)| t);
    let t_naive = stats::naive_t(ic_values);
    // p 值以 NW t 为准，NW 不可用时退回朴素 t（与 TSP 一致）。
    let p_value = match (t_nw, t_naive) {
        (Some(t), _) => Some(stats::normal_two_sided_p(t)),
        (None, Some(t)) => Some(stats::normal_two_sided_p(t)),
        _ => None,
    };
    Significance {
        t_nw,
        t_naive,
        p_value,
        q_value: None,
        nw_lag: 1,
    }
}

/// 结论判读。
///
/// 口径固定为 **`|t_nw| ≥ 2` 且 `q ≤ 0.1`**（方案 §6.6）。
/// 单因子检验没有批 → `q` 缺失 → 退回用 `p` 判 FDR 那一半。
pub fn judge(significance: &Significance) -> Verdict {
    let Some(t) = significance.t_nw else {
        return Verdict::Ineffective;
    };
    let significant = t.abs() >= 2.0;
    let fdr_ok = match significance.q_value.or(significance.p_value) {
        Some(q) => q <= 0.1,
        None => false,
    };
    match (significant, fdr_ok) {
        (true, true) => Verdict::Effective,
        (true, false) | (false, true) => Verdict::Weak,
        (false, false) => Verdict::Ineffective,
    }
}

/// 批内 BH-FDR 校正 —— q 值**必须批内统一计算**（方案 §6.6）。
///
/// 挖 N 个因子必有一个「显著」，不校正等于自欺。
pub fn apply_batch_fdr(reports: &mut [FactorReport]) {
    let ps: Vec<Option<f64>> = reports.iter().map(|r| r.significance.p_value).collect();
    let qs = stats::bh_fdr_qvalues(&ps);
    for (report, q) in reports.iter_mut().zip(qs.iter()) {
        report.significance.q_value = *q;
        report.verdict = judge(&report.significance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn config() -> ValidationConfig {
        ValidationConfig {
            factor_id: "ma_bias20".to_string(),
            factor_version: 1,
            asset_type: "stock".to_string(),
            start: d(1),
            end: d(10),
            horizon: 1,
            rebalance: Rebalance::Daily,
            n_groups: 5,
            weighting: GroupWeighting::Equal,
            cost: CostModel::default(),
        }
    }

    /// 10 只票 × 10 天：因子值 = 序号，前向收益随序号递增。
    fn synthetic_panel() -> Vec<Sample> {
        let mut out = Vec::new();
        for s in 0..10usize {
            let sym = format!("S{s:02}");
            for day in 1..=10u32 {
                let base = 10.0 + s as f64;
                let close = base * (1.0 + s as f64 * 0.001 * day as f64);
                out.push(Sample {
                    symbol: sym.clone(),
                    date: d(day),
                    factor: Some(s as f64),
                    close: Some(close),
                });
            }
        }
        out
    }

    #[test]
    fn the_ic_of_a_perfectly_ordered_panel_is_one() {
        let report = validate(&config(), &synthetic_panel());
        // 10 个交易日：末尾 1 天（horizon=1）没有前向收益 → 计入 dropped。
        assert_eq!(report.ic.n_days, 9);
        assert_eq!(report.ic.dropped_days, 1);
        for p in &report.ic.series {
            assert!((p.ic - 1.0).abs() < 1e-9, "ic = {}", p.ic);
        }
        assert!((report.ic.mean.expect("mean") - 1.0).abs() < 1e-9);
        // IC 恒为 1 → 标准差为 0 → **IR 无定义**（不是 0，也不是 ∞）。
        assert!(report.ic.std.expect("std").abs() < 1e-12);
        assert!(report.ic.ir.is_none(), "零方差的 IR 必须是 None, 不能是 0");
    }

    #[test]
    fn a_reversed_panel_has_a_negative_ic() {
        let mut panel = synthetic_panel();
        for s in panel.iter_mut() {
            s.factor = s.factor.map(|v| -v);
        }
        let report = validate(&config(), &panel);
        for p in &report.ic.series {
            assert!((p.ic + 1.0).abs() < 1e-9, "ic = {}", p.ic);
        }
        assert!(report.ic.win_rate.expect("win_rate").abs() < 1e-12);
    }

    #[test]
    fn a_constant_cross_section_is_dropped_and_counted() {
        let mut panel = synthetic_panel();
        // 第 5 天全同值 → 秩无方差 → 该日剔除。
        for s in panel.iter_mut().filter(|s| s.date == d(5)) {
            s.factor = Some(1.0);
        }
        let report = validate(&config(), &panel);
        // 第 5 天（全同值）+ 最后一天（无前向收益）→ 2 天被剔除。
        assert_eq!(report.ic.n_days, 8);
        assert_eq!(report.ic.dropped_days, 2);
    }

    #[test]
    fn nan_factor_values_drop_the_day_out_of_the_ic_series() {
        let mut panel = synthetic_panel();
        for s in panel.iter_mut().filter(|s| s.date == d(3)) {
            s.factor = None;
        }
        let report = validate(&config(), &panel);
        // 第 3 天（全 NaN）+ 最后一天（无前向收益）→ 2 天被剔除。
        assert_eq!(report.ic.n_days, 8);
        assert_eq!(report.ic.dropped_days, 2);
    }

    #[test]
    fn the_long_short_portfolio_is_marked_as_not_executable() {
        let report = validate(&config(), &synthetic_panel());
        let ls = report
            .long_short
            .expect("long short must exist for n_groups >= 2");
        assert_eq!(ls.portfolio_type, "theoretical_factor_spread");
        assert!(
            !ls.executable_short,
            "shorting is not executable in A-shares"
        );
        assert!(report
            .limitations
            .iter()
            .any(|l| l.contains("executable_short")));
    }

    #[test]
    fn the_limitations_always_carry_the_nw_lag_and_the_horizon() {
        let mut cfg = config();
        cfg.horizon = 5;
        let report = validate(&cfg, &synthetic_panel());
        assert!(report.limitations.iter().any(|l| l.contains("nw_lag: 1")));
        assert!(report.limitations.iter().any(|l| l.contains("horizon: 5")));
    }

    #[test]
    fn the_neutralized_ic_stays_null() {
        // §6.6：字段只预留，不填充。
        let report = validate(&config(), &synthetic_panel());
        assert!(report.ic_neutralized.is_none());
    }

    #[test]
    fn a_single_group_report_has_no_long_short() {
        let mut cfg = config();
        cfg.n_groups = 1;
        let report = validate(&cfg, &synthetic_panel());
        assert!(report.long_short.is_none());
        assert!(report.groups.is_empty());
    }

    #[test]
    fn equal_factor_values_are_never_split_across_buckets() {
        // 10 只票、同一个因子值 → 全部落进同一个桶。
        let mut panel = synthetic_panel();
        for s in panel.iter_mut() {
            s.factor = Some(7.0);
        }
        let report = validate(&config(), &panel);
        // 全同值 → 平均秩 = (1+10)/2 = 5.5 → 桶号 = floor((5.5-1)·5/10)+1 = 3。
        // 关键是**只有一个组有持仓** —— 等值绝不拆组。
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].group, 3);
    }

    #[test]
    fn the_batch_fdr_is_consistent_within_the_batch() {
        let mut a = validate(&config(), &synthetic_panel());
        let mut b = validate(&config(), &synthetic_panel());
        b.factor_id = "other".to_string();
        // 人为给 b 一个更小的 p 值（更强的信号）。
        b.significance.p_value = Some(1e-8);
        a.significance.p_value = Some(0.5);
        let mut reports = vec![a, b];
        apply_batch_fdr(&mut reports);
        // 批内统一：两个 q 值都由同一组 p 值算出。
        let q_a = reports[0].significance.q_value.expect("q");
        let q_b = reports[1].significance.q_value.expect("q");
        assert!(q_b < q_a);
        // m = 2：rank 1 的 p 乘 m/rank = 1e-8·2/1 = 2e-8。
        assert!((q_b - 2e-8).abs() < 1e-15, "q_b = {q_b}");
        assert!((q_a - 0.5).abs() < 1e-15, "q_a = {q_a}");
    }

    #[test]
    fn weekly_rebalance_dates_are_the_first_trading_day_of_each_week() {
        // 2024-01-01 是周一。
        let dates: Vec<NaiveDate> = (1..=15).map(d).collect();
        let weekly = Rebalance::Weekly.rebalance_dates(&dates);
        assert_eq!(weekly.len(), 3, "15 天跨 3 个 ISO 周: {weekly:?}");
        assert_eq!(weekly[0], d(1));
        assert_eq!(weekly[1], d(8));
        assert_eq!(weekly[2], d(15));
    }

    #[test]
    fn monthly_rebalance_dates_are_the_first_trading_day_of_each_month() {
        let dates: Vec<NaiveDate> = (1..=31).map(d).collect();
        let monthly = Rebalance::Monthly.rebalance_dates(&dates);
        assert_eq!(monthly.len(), 1);
        assert_eq!(monthly[0], d(1));
    }

    #[test]
    fn the_annualization_factor_matches_the_rebalance_frequency() {
        assert_eq!(Rebalance::Daily.annualization(), 252.0);
        assert_eq!(Rebalance::Weekly.annualization(), 52.0);
        assert_eq!(Rebalance::Monthly.annualization(), 12.0);
    }

    #[test]
    fn the_round_trip_cost_is_two_commissions_plus_stamp_tax_plus_two_slippages() {
        let cost = CostModel {
            commission: 0.00025,
            stamp_tax: 0.001,
            slippage: 0.001,
        };
        assert!((cost.round_trip() - 0.0035).abs() < 1e-12);
    }

    #[test]
    fn the_day_accounting_adds_up_to_the_trading_days_in_the_window() {
        // `n_days + dropped_days` = 区间内的全部交易日 —— 账目必须对得上。
        let report = validate(&config(), &synthetic_panel());
        assert_eq!(report.ic.n_days + report.ic.dropped_days, 10);

        // horizon=3 → 末尾 3 天没有前向收益。
        let mut cfg = config();
        cfg.horizon = 3;
        let report = validate(&cfg, &synthetic_panel());
        assert_eq!(report.ic.n_days + report.ic.dropped_days, 10);
        assert_eq!(report.ic.dropped_days, 3);
        assert_eq!(report.ic.n_days, 7);
    }

    #[test]
    fn a_suspended_stock_does_not_shift_the_forward_return_window() {
        // ★ 前向收益按**市场日期轴**定位目标日（不是该股自己的第 N 根 bar）。
        //   S00 在第 3 天停牌 → 它的 1 日前向收益在第 2 天应指向**第 3 天**
        //   的价格（缺价 → 该样本作废），而不是悄悄指向第 4 天。
        let mut panel = synthetic_panel();
        panel.retain(|s| !(s.symbol == "S00" && s.date == d(3)));
        let report = validate(&config(), &panel);
        // S00 在第 2 天的样本作废 → 该截面只剩 9 个有效样本 → IC 仍然有效。
        assert_eq!(report.ic.n_days, 9);
        // 但停牌日的**其它票**仍正常算 IC（截面够大就不受影响）。
        assert_eq!(report.ic.dropped_days, 1);
    }

    #[test]
    fn the_turnover_of_a_static_top_group_is_zero() {
        // 因子值不变 → 顶组成分不变 → 换手率 0。
        let report = validate(&config(), &synthetic_panel());
        let turnover = report.turnover.expect("turnover");
        assert!(turnover.abs() < 1e-12, "turnover = {turnover}");
    }
}
