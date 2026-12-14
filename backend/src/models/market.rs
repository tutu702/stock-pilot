//! 行情领域类型。
//!
//! TickFlow 适配器(`adapters::tickflow`)、内存行情缓存
//! (`jobs::market_sampler`)、行情路由共享这组类型。
//!
//! 字段名与 JSON 响应键一致,handler 保持薄壳不做额外映射。

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// China Standard Time (UTC+8). The market runs on CST so the trading-session
/// checks in `jobs::market_sampler` need a stable timezone handle.
pub static CST: FixedOffset = FixedOffset::east_opt(8 * 3600).expect("CST +08:00 offset is valid");

/// Session identifier returned by `GET /api/v1/market/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarketSession {
    Morning,
    Afternoon,
    Closed,
}

/// Per-stock quote snapshot — the unit the 3s sampler writes into the
/// in-memory cache and into Redis (`market:snapshot:{code}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub code: String,
    pub name: String,
    pub price: f64,
    pub change: f64,
    pub change_pct: f64,
    pub open: f64,
    pub prev_close: f64,
    pub high: f64,
    pub low: f64,
    pub volume: i64,
    pub amount: f64,
    pub turnover_pct: Option<f64>,
    pub pe_ttm: Option<f64>,
    pub pb: Option<f64>,
    pub timestamp: DateTime<FixedOffset>,
}

impl Quote {
    /// A 股配色:红涨绿跌。统一封装在这里,handler 不需要关心;
    /// 边界值由单元测试覆盖。
    pub fn direction(&self) -> QuoteDirection {
        if self.change > 0.0 {
            QuoteDirection::Up
        } else if self.change < 0.0 {
            QuoteDirection::Down
        } else {
            QuoteDirection::Flat
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteDirection {
    Up,
    Down,
    Flat,
}

/// One bar in a kline series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KlineBar {
    pub ts: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: i64,
    pub amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KlineResponse {
    pub period: String,
    pub code: String,
    pub bars: Vec<KlineBar>,
    /// 服务端计算的技术指标。响应中始终存在,warm-up 期间未定义的
    /// 指标以 `null` 占位。
    pub indicators: KlineIndicators,
}

/// Server-computed technicals shipped with each kline response. Inner
/// vectors are 1:1 with [`KlineResponse::bars`]; `null` entries correspond
/// to warm-up samples (e.g. the first 5 bars for MA5) so the frontend
/// can align index-by-index without skipping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct KlineIndicators {
    #[serde(default)]
    pub ma5: Vec<Option<f64>>,
    #[serde(default)]
    pub ma10: Vec<Option<f64>>,
    #[serde(default)]
    pub ma20: Vec<Option<f64>>,
    #[serde(default)]
    pub ma60: Vec<Option<f64>>,
    #[serde(default)]
    pub macd: MacdSet,
    #[serde(default)]
    pub kdj: KdjSet,
    /// RSI(14).
    #[serde(default)]
    pub rsi: Vec<Option<f64>>,
    /// Bollinger bands (MA20 ± 2σ).
    #[serde(default)]
    pub boll: BollSet,
    /// Moving averages of the traded volume (the volume pane's rails).
    #[serde(default)]
    pub vol_ma5: Vec<Option<f64>>,
    #[serde(default)]
    pub vol_ma10: Vec<Option<f64>>,
    /// Turnover rate in percent — `None` when the free-float share count
    /// is unknown.
    #[serde(default)]
    pub turnover: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BollSet {
    /// MA20 + 2σ.
    pub upper: Vec<Option<f64>>,
    /// MA20.
    pub mid: Vec<Option<f64>>,
    /// MA20 − 2σ.
    pub lower: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MacdSet {
    /// EMA(fast) − EMA(slow). `None` until slow-period samples exist.
    pub diff: Vec<Option<f64>>,
    /// Signal-line EMA of `diff`. `None` until signal-period samples exist.
    pub dea: Vec<Option<f64>>,
    /// `2 * (diff - dea)` histogram. `None` until signal-period samples exist.
    pub hist: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct KdjSet {
    /// %K — fast stochastic.
    pub k: Vec<Option<f64>>,
    /// %D — slow stochastic (SMA of K over the last 3 periods).
    pub d: Vec<Option<f64>>,
    /// %J — `3K - 2D`. Sometimes used as a leading signal.
    pub j: Vec<Option<f64>>,
}

/// One minute-bar of intraday data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntradayPoint {
    pub ts: String,
    pub price: f64,
    pub volume: i64,
    pub avg_price: f64,
}

/// Index quote (上证 / 深证 / 创业板 / 科创综指).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexQuote {
    pub code: String,
    pub name: String,
    pub price: f64,
    pub change: f64,
    pub change_pct: f64,
    pub timestamp: DateTime<FixedOffset>,
}

/// Whole-market stats returned by `GET /api/v1/market/stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketStats {
    pub advance: u32,
    pub decline: u32,
    pub limit_up: u32,
    pub limit_down: u32,
    pub flat: u32,
    /// The traded value of the whole market (yuan).
    pub total_amount: f64,
    /// The average traded value per stock (yuan).
    pub avg_amount: f64,
    pub timestamp: DateTime<FixedOffset>,
}

/// A board (板块) and its constituents — the upstream publishes the 申万
/// industry classification as universes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    /// The upstream's universe id — `CN_Equity_SW1_220203`.
    pub id: String,
    /// The board name without the level prefix — `基础化工`.
    pub name: String,
    /// The classification level — `SW1` | `SW2` | `SW3`.
    pub level: String,
    /// The constituent symbols — `000001.SZ`.
    pub symbols: Vec<String>,
}

/// One board (板块) in the sector ranking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorItem {
    pub rank: u32,
    /// The board name — `基础化工`.
    pub name: String,
    /// How many stocks the board holds.
    pub count: u32,
    /// Equal-weighted average change of the constituents (percent).
    pub change_pct: f64,
    /// The strongest constituent of the board.
    pub leader: Option<SectorLeader>,
}

/// The stock leading a board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorLeader {
    pub code: String,
    pub name: String,
    pub change_pct: f64,
}

/// The sector ranking of `GET /market/sectors`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectorResponse {
    /// Which boards were ranked — `all` | `industry` | `concept`.
    pub kind: String,
    pub items: Vec<SectorItem>,
    pub as_of: DateTime<FixedOffset>,
}

/// N 日涨跌幅的窗口(交易日)。
///
/// 榜单里的 `change_pct_nd` 用它: 最新价 ÷ N 个交易日前的收盘价 − 1。
/// 前端按它渲染列名(「5日涨跌幅」), 所以它是**接口契约的一部分** ——
/// 改窗口要同时改前端默认文案。
pub const ND_WINDOW: u32 = 5;

/// One row in a rankings list (gainers / losers / amount / turnover).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankItem {
    pub rank: u32,
    pub code: String,
    pub name: String,
    pub price: f64,
    #[serde(default)]
    pub change_pct: f64,
    #[serde(default)]
    pub amount: f64,
    /// 成交量(手) —— 换手率由它与流通股本推导。
    #[serde(default)]
    pub volume: i64,
    /// The turnover rate in percent — `None` when the upstream omits it.
    #[serde(default)]
    pub turnover_pct: Option<f64>,
    /// N 日涨跌幅(百分数) —— 上游不给, 由服务层按本地日线推导。
    #[serde(default)]
    pub change_pct_nd: Option<f64>,
    #[serde(default)]
    pub sparkline: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankResponse {
    #[serde(rename = "type")]
    pub rank_type: String,
    pub items: Vec<RankItem>,
    pub as_of: DateTime<FixedOffset>,
    /// `change_pct_nd` 的窗口(交易日) —— 前端按它渲染列名。
    #[serde(default = "default_nd_window")]
    pub nd_window: u32,
}

fn default_nd_window() -> u32 {
    ND_WINDOW
}

/// Result of `GET /api/v1/market/status`. `data_source` is always `"tickflow"`
/// for now — a future fallback adapter would surface its own name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketStatus {
    pub is_trading: bool,
    pub session: MarketSession,
    pub server_time: DateTime<FixedOffset>,
    pub last_data_update: DateTime<FixedOffset>,
    pub data_source: String,
    pub delay_seconds: u32,
}

// ============================================================================
// 榜单排序 —— 四个榜单共用这一套实现
// ============================================================================

/// 榜单类型 —— 路由层的 `rank/:type` 与前端四个页签一一对应。
pub const RANK_TYPES: [&str; 5] = ["gainers", "losers", "amount", "volume", "turnover"];

/// 把全市场报价排成榜单。
///
/// ★ 口径与参考实现一致(`tick-stock-panel` 的 `market_overview_builder._top_rows`):
///   * **排序键缺失的标的不进榜**, 不占榜位。
///     否则「换手率榜」会退化成「代码顺序的前 10 只」—— 所有标的都缺换手率时
///     排序键彼此相等, 稳定排序保持原序, 榜上全是 `—`。
///   * 涨跌幅榜额外剔除「涨跌幅算不出来」的标的(前收盘缺失 ⇒ 涨跌无从谈起),
///     否则这些行会沉到跌幅榜的头部, 让跌幅榜看起来一片 0.00%。
///
/// 名次稳定: 排序键相同时按代码升序, 免得每次刷新名次乱跳。
pub fn rank_quotes(quotes: &[Quote], rank_type: &str, limit: u32) -> Vec<RankItem> {
    let mut rows: Vec<&Quote> = match rank_type {
        // 换手率榜 —— 没有换手率的标的不进榜。
        "turnover" => quotes.iter().filter(|q| q.turnover_pct.is_some()).collect(),
        // 涨跌幅榜 —— 两类标的不进榜:
        //   ① 涨跌幅算不出来的(前收盘缺失**且**没有涨跌幅字段);
        //   ② **没有价格**的(退市 / 长期停牌, 现价落成 0 ⇒ 涨跌幅 -100.00%)。
        //      这类行会让跌幅榜头部挂着一串 -100.00% —— 不是真实跌幅。
        "gainers" | "losers" => quotes
            .iter()
            .filter(|q| q.price > 0.0 && (q.prev_close > 0.0 || q.change_pct != 0.0))
            .collect(),
        _ => quotes.iter().collect(),
    };

    match rank_type {
        "gainers" => sort_desc(&mut rows, |q| q.change_pct),
        "losers" => sort_asc(&mut rows, |q| q.change_pct),
        // 成交额榜 —— 按成交额(元), 不是成交量。
        "amount" => sort_desc(&mut rows, |q| q.amount),
        // 成交量榜 —— 按成交量(手)。
        "volume" => rows.sort_by(|a, b| b.volume.cmp(&a.volume).then_with(|| a.code.cmp(&b.code))),
        "turnover" => sort_desc(&mut rows, |q| q.turnover_pct.unwrap_or(f64::NEG_INFINITY)),
        // 未知类型按涨幅榜处理(与适配器旧行为一致)。
        _ => sort_desc(&mut rows, |q| q.change_pct),
    }

    rows.into_iter()
        .take(limit as usize)
        .enumerate()
        .map(|(idx, q)| RankItem {
            rank: (idx + 1) as u32,
            code: q.code.clone(),
            name: q.name.clone(),
            price: q.price,
            change_pct: q.change_pct,
            amount: q.amount,
            volume: q.volume,
            turnover_pct: q.turnover_pct,
            // N 日涨跌幅要本地日线, 由服务层补 —— 这里先留空。
            change_pct_nd: None,
            sparkline: Vec::new(),
        })
        .collect()
}

/// 升序排(小的在前), 键相等按代码升序。
fn sort_asc<F: Fn(&Quote) -> f64>(rows: &mut [&Quote], key: F) {
    rows.sort_by(|a, b| {
        let (x, y) = (key(a), key(b));
        match x.partial_cmp(&y) {
            Some(std::cmp::Ordering::Equal) | None => a.code.cmp(&b.code),
            Some(other) => other,
        }
    });
}

/// 降序排(大的在前), 键相等按代码升序。
fn sort_desc<F: Fn(&Quote) -> f64>(rows: &mut [&Quote], key: F) {
    rows.sort_by(|a, b| {
        let (x, y) = (key(a), key(b));
        match y.partial_cmp(&x) {
            Some(std::cmp::Ordering::Equal) | None => a.code.cmp(&b.code),
            Some(other) => other,
        }
    });
}

/// 换手率(百分数) —— 成交量(手) ÷ 流通股本(股)。
///
/// 口径与参考实现一致(`volume(手) × 10000 / float_shares(股)`)。
/// 股本缺失或成交量为 0 时**不编数** —— 返回 `None`, 界面显示 `—`。
pub fn turnover_pct_of(volume_lots: i64, float_shares: Option<f64>) -> Option<f64> {
    let shares = float_shares.filter(|f| *f > 0.0)?;
    if volume_lots <= 0 {
        return None;
    }
    Some(volume_lots as f64 * 100.0 / shares * 100.0)
}

/// 补换手率 —— **上游没给**时按本地流通股本推导。**纯函数**。
///
/// ★ 上游快照（扶摇 / TickFlow）**既不带换手率也不带股本** ⇒ 换手率只能
///   由本地 `instrument_profile.float_shares` 推导（口径与参考实现一致：
///   `换手率 = 成交量(手) × 10000 / 流通股本(股)`）。
///   股本缺失时**留空** —— 界面显示 `—`，不拿总股本或估算值糊弄。
///
/// 上游给了就**以上游为准**（它是权威口径）。
pub fn derive_turnover_pct(quote: &mut Quote, float_shares: Option<f64>) {
    if quote.turnover_pct.is_none() {
        quote.turnover_pct = float_shares.and_then(|s| turnover_pct_of(quote.volume, Some(s)));
    }
}

/// N 日涨跌幅(百分数) —— 最新价 ÷ N 个交易日前的收盘价 − 1。
///
/// 基准收盘价缺失或非正时返回 `None`(**不编数**)。
pub fn nd_change_pct(price: f64, base_close: Option<f64>) -> Option<f64> {
    let base = base_close.filter(|c| *c > 0.0)?;
    if price <= 0.0 {
        return None;
    }
    Some((price / base - 1.0) * 100.0)
}

/// Lightweight fundamentals block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fundamentals {
    /// The company name.
    pub name: String,
    /// The industry of the company (from `stock_basic`).
    pub industry: String,
    /// The listing date — `YYYY-MM-DD`.
    pub listing_date: Option<String>,
    /// The reporting period the numbers belong to — `YYYY-MM-DD`.
    pub period_end: Option<String>,
    /// When the report was published.
    pub announce_date: Option<String>,

    /// The last traded price — the valuation ratios are derived from it.
    pub price: Option<f64>,
    /// Price / earnings (static, based on the last annual EPS).
    pub pe: Option<f64>,
    /// Price / book value per share.
    pub pb: Option<f64>,
    /// Market capitalisation / revenue.
    pub ps: Option<f64>,
    /// Total market capitalisation (yuan).
    pub market_cap: Option<f64>,
    /// Free-float market capitalisation (yuan).
    pub float_cap: Option<f64>,

    /// Return on equity (percent).
    pub roe: Option<f64>,
    /// Return on assets (percent).
    pub roa: Option<f64>,
    /// Gross margin (percent).
    pub gross_margin: Option<f64>,
    /// Net margin (percent).
    pub net_margin: Option<f64>,

    /// Year-on-year revenue growth (percent).
    pub revenue_yoy: Option<f64>,
    /// Year-on-year net profit growth (percent).
    pub net_income_yoy: Option<f64>,

    /// Basic earnings per share.
    pub eps: Option<f64>,
    /// Book value per share.
    pub bps: Option<f64>,
    /// Operating cash flow per share.
    pub ocfps: Option<f64>,

    /// Debt-to-asset ratio (percent).
    pub debt_to_asset_ratio: Option<f64>,
    pub total_assets: Option<f64>,
    pub total_liabilities: Option<f64>,
    pub total_equity: Option<f64>,

    /// Revenue of the period (yuan).
    pub revenue: Option<f64>,
    /// Net profit of the period (yuan).
    pub net_income: Option<f64>,
    /// Net operating cash flow of the period (yuan).
    pub net_operating_cash_flow: Option<f64>,
    /// Capital expenditure of the period (yuan).
    pub capex: Option<f64>,

    /// Total shares (股).
    pub total_shares: Option<f64>,
    /// Free-float shares (股).
    pub float_shares: Option<f64>,
}

/// The raw financial statements of one instrument — the upstream payload
/// before the price is folded in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Financials {
    pub period_end: Option<String>,
    pub announce_date: Option<String>,
    pub eps: Option<f64>,
    pub bps: Option<f64>,
    pub ocfps: Option<f64>,
    pub roe: Option<f64>,
    pub roa: Option<f64>,
    pub gross_margin: Option<f64>,
    pub net_margin: Option<f64>,
    pub revenue_yoy: Option<f64>,
    pub net_income_yoy: Option<f64>,
    pub debt_to_asset_ratio: Option<f64>,
    pub revenue: Option<f64>,
    pub net_income: Option<f64>,
    pub total_assets: Option<f64>,
    pub total_liabilities: Option<f64>,
    pub total_equity: Option<f64>,
    pub net_operating_cash_flow: Option<f64>,
    pub capex: Option<f64>,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
    pub listing_date: Option<String>,
}

/// One daily bar of one instrument — the batch endpoint's row format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyBarRow {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Trading day — `YYYY-MM-DD`.
    pub trade_date: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// Volume in lots (100 shares).
    pub volume: i64,
    /// Amount in yuan.
    pub amount: f64,
}

/// One ex-rights event of one instrument.
///
/// `ex_factor` is the ratio between the close before the event and the
/// exchange reference price — `10.0 / 9.5 = 1.0526` for a 0.5 yuan cash
/// dividend. It is a **per-event** ratio, not the cumulative chain: the
/// consumer multiplies the ratios of the events after a date to get the
/// forward-adjusted price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdjFactorRow {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Ex-date — `YYYY-MM-DD`.
    pub trade_date: String,
    /// The per-event ratio (> 1.0 for a cash dividend).
    pub ex_factor: f64,
}

/// The static facts of one instrument.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentInfo {
    /// Bare ticker — `600519`.
    pub code: String,
    pub name: String,
    /// `stock` / `etf` / `index` / …
    pub asset_type: String,
    pub total_shares: Option<f64>,
    pub float_shares: Option<f64>,
    /// Listing date — `YYYY-MM-DD`.
    pub listing_date: Option<String>,
}

/// 价格口径 —— 回测与面板用哪一档价。
///
/// 方案 §8.3：`raw` 是**成交与费用**用的原始日 K；`hfq` / `qfq` 是
/// **信号**用的连续价系。三档都要能落到同一个 `price_basis` 字段里,
/// 所以这里是**数据契约**(models 层),不是回测内部的枚举。
///
/// ★ 与 `TSP` 的差异:TSP 还有 `dynamic` 档,但那是它的签名商业扩展
///   (≥0.1.0a2),本项目只做三档(方案 §15 第 6 条)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PriceBasis {
    /// 不复权 —— 成交价、费用都用它。
    Raw,
    /// 后复权 —— `raw × cum_factor(当日)`,与锚点无关。
    Hfq,
    /// 前复权 —— `raw × cum_factor(当日) / cum_factor(锚点)`,**依赖锚点**。
    Qfq,
}

impl PriceBasis {
    /// Wire form — the value stored in `RunSpec.price_basis`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Hfq => "hfq",
            Self::Qfq => "qfq",
        }
    }

    /// Parse the wire form. Unknown spellings are rejected rather than
    /// silently defaulting — a typo in a request must not change the
    /// price basis of a backtest without anybody noticing.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "raw" => Some(Self::Raw),
            "hfq" => Some(Self::Hfq),
            "qfq" => Some(Self::Qfq),
            _ => None,
        }
    }
}

/// One corporate-action event the upstream **reported** but that could not
/// be turned into a usable ratio.
///
/// ★ 扶摇侧推比值要三样东西:除权日**前**最后一个有成交的收盘价、交易所
///   参考价、以及涨跌停自检。任何一样缺失,这条事件就被**静默丢掉**
///   (`adapters/fuyao/mapping.rs` 的三处 `continue`)。
///   丢掉的事件 = 累积链少乘一段 → 之后的复权价全错,而库里看起来
///   「有数据」。所以上游必须**把丢掉的报回来**,由同步层记账。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdjFactorDrop {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Ex-date — `YYYY-MM-DD`.
    pub trade_date: String,
    /// `no_prev_close` / `no_reference_price` / `limit_check_failed` / …
    pub reason: String,
}

/// The result of one `adj_factors` call: the usable ratios **and** the
/// events the upstream had to drop on the way.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AdjFactorBatch {
    pub rows: Vec<AdjFactorRow>,
    pub dropped: Vec<AdjFactorDrop>,
}

/// One row of the `adj_factor` table — a **single** corporate-action event.
///
/// ★ `ex_factor` 是**单事件比值**(> 1 表示现金分红),不是累积链;
///   `cum_factor` 是**后复权累积**(截至该事件的 `ex_factor` 连乘),与锚点无关。
///   累积链由消费方按事件顺序相乘得出 —— provider 只给单事件比值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdjFactorRecord {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Ex-date.
    pub trade_date: chrono::NaiveDate,
    /// The per-event ratio (> 1.0 for a cash dividend).
    pub ex_factor: f64,
    /// The cumulative back-adjusted factor at this event.
    pub cum_factor: f64,
    /// Which provider produced it — `tickflow` / `fuyao`.
    pub source: String,
}

/// One event to write into `adj_factor`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdjFactorUpsert {
    pub trade_date: chrono::NaiveDate,
    /// The per-event ratio (> 1.0 for a cash dividend).
    pub ex_factor: f64,
    /// The cumulative back-adjusted factor at this event.
    pub cum_factor: f64,
}

/// One `adj_factor_sync_log` row — the audit trail for a sync run.
///
/// ★ provider 会**静默丢弃**推不出的除权事件(`fuyao/mapping.rs:187`
///   的 `continue`)。丢事件 ≠ 缺行 —— 累积链少乘一段,qfq 价错但库里
///   看起来「有数据」(比缺行更危险)。所以每一轮同步都要记账:
///   `events_dropped > 0` 的标的在回测里要报警。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdjSyncLogEntry {
    /// Bare ticker — `600519`.
    pub code: String,
    /// Events the provider reported.
    pub events_total: i32,
    /// Events actually written.
    pub events_emitted: i32,
    /// Events the provider dropped.
    pub events_dropped: i32,
    /// Which events were dropped, and why (`no_prev_close` /
    /// `no_reference_price` / `limit_check_failed` / …).
    ///
    /// The list carries the **ex-date** of every dropped event, so the
    /// loader can tell a still-missing link from one that a later sync
    /// has since resolved.
    pub dropped_reasons: Vec<AdjFactorDrop>,
    /// Which provider produced it.
    pub source: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(code: &str, change_pct: f64, amount: f64, turnover: Option<f64>) -> Quote {
        Quote {
            code: code.to_string(),
            name: code.to_string(),
            price: 10.0,
            change: 0.0,
            change_pct,
            open: 10.0,
            // 前收盘齐全 —— 涨跌幅算得出来。
            prev_close: 10.0,
            high: 10.0,
            low: 10.0,
            volume: 1000,
            amount,
            turnover_pct: turnover,
            pe_ttm: None,
            pb: None,
            timestamp: DateTime::from_timestamp(0, 0).unwrap().with_timezone(&CST),
        }
    }

    #[test]
    fn gainers_and_losers_are_opposite_orders() {
        let quotes = vec![
            quote("SZ000001", 3.0, 100.0, None),
            quote("SZ000002", -5.0, 100.0, None),
            quote("SZ000003", 1.0, 100.0, None),
        ];
        let gainers = rank_quotes(&quotes, "gainers", 10);
        assert_eq!(gainers[0].code, "SZ000001");
        assert_eq!(gainers[1].code, "SZ000003");
        assert_eq!(gainers[2].code, "SZ000002");

        let losers = rank_quotes(&quotes, "losers", 10);
        assert_eq!(losers[0].code, "SZ000002");
        assert_eq!(losers[1].code, "SZ000003");
        assert_eq!(losers[2].code, "SZ000001");
        // 两个榜的行**不能重合** —— 之前跌幅榜会拿到涨幅榜的数据。
        assert_ne!(gainers[0].code, losers[0].code);
    }

    #[test]
    fn the_amount_board_ranks_by_traded_value() {
        let quotes = vec![
            quote("SZ000001", 9.0, 100.0, None),
            quote("SZ000002", 1.0, 9_000.0, None),
            quote("SZ000003", 5.0, 500.0, None),
        ];
        let board = rank_quotes(&quotes, "amount", 10);
        assert_eq!(board[0].code, "SZ000002");
        assert_eq!(board[1].code, "SZ000003");
        assert_eq!(board[2].code, "SZ000001");
    }

    #[test]
    fn the_turnover_board_drops_rows_without_a_turnover_rate() {
        // 全部缺换手率时, 榜单**不该**退化成「代码顺序的前 10 只」。
        let quotes = vec![
            quote("SZ000001", 1.0, 100.0, None),
            quote("SZ000002", 2.0, 100.0, None),
        ];
        assert!(rank_quotes(&quotes, "turnover", 10).is_empty());

        let quotes = vec![
            quote("SZ000001", 1.0, 100.0, Some(0.5)),
            quote("SZ000002", 2.0, 100.0, Some(7.5)),
            quote("SZ000003", 3.0, 100.0, None),
        ];
        let board = rank_quotes(&quotes, "turnover", 10);
        assert_eq!(board.len(), 2);
        assert_eq!(board[0].code, "SZ000002");
        assert_eq!(board[0].turnover_pct, Some(7.5));
    }

    #[test]
    fn rows_with_an_unknown_change_never_reach_the_change_boards() {
        // 前收盘缺失 ⇒ 涨跌幅算不出来 ⇒ 不进涨跌幅榜(否则会沉到跌幅榜头部)。
        let mut broken = quote("SZ000001", 0.0, 100.0, None);
        broken.prev_close = 0.0;
        let quotes = vec![broken, quote("SZ000002", -3.0, 100.0, None)];

        let losers = rank_quotes(&quotes, "losers", 10);
        assert_eq!(losers.len(), 1);
        assert_eq!(losers[0].code, "SZ000002");

        // 上游直接给了涨跌幅但没给前收盘 —— 涨跌幅是**真的**, 不该被剔除。
        let mut known = quote("SZ000003", -2.0, 100.0, None);
        known.prev_close = 0.0;
        let quotes = vec![known];
        assert_eq!(rank_quotes(&quotes, "losers", 10).len(), 1);
    }

    #[test]
    fn delisted_rows_with_no_price_never_reach_the_change_boards() {
        // 退市 / 长期停牌: 现价落成 0 ⇒ 涨跌幅 -100.00%。
        // 这类行不是真实跌幅, 不能挂在跌幅榜头部。
        let mut dead = quote("SZ000001", -100.0, 0.0, None);
        dead.price = 0.0;
        let quotes = vec![dead, quote("SZ000002", -3.0, 100.0, None)];

        let losers = rank_quotes(&quotes, "losers", 10);
        assert_eq!(losers.len(), 1);
        assert_eq!(losers[0].code, "SZ000002");
        assert!((losers[0].change_pct + 3.0).abs() < 1e-9);

        // 涨幅榜同理 —— 那一行也不该占位。
        assert_eq!(rank_quotes(&quotes, "gainers", 10).len(), 1);
    }

    #[test]
    fn the_limit_caps_the_board_and_the_rank_is_one_based() {
        let quotes: Vec<Quote> = (0..5)
            .map(|i| quote(&format!("SZ00000{i}"), i as f64, 100.0, None))
            .collect();
        let board = rank_quotes(&quotes, "gainers", 3);
        assert_eq!(board.len(), 3);
        assert_eq!(board[0].rank, 1);
        assert_eq!(board[2].rank, 3);
        assert_eq!(board[0].code, "SZ000004");
    }

    #[test]
    fn turnover_rate_uses_lots_and_float_shares() {
        // 1000 手 = 10 万股; 流通股本 1000 万股 ⇒ 换手率 1%。
        let pct = turnover_pct_of(1000, Some(10_000_000.0)).expect("turnover");
        assert!((pct - 1.0).abs() < 1e-9);
        // 股本缺失 / 成交量为 0 ⇒ 不编数。
        assert_eq!(turnover_pct_of(1000, None), None);
        assert_eq!(turnover_pct_of(1000, Some(0.0)), None);
        assert_eq!(turnover_pct_of(0, Some(10_000_000.0)), None);
    }

    #[test]
    fn the_turnover_is_derived_when_the_upstream_does_not_carry_it() {
        // 上游没给 ⇒ 用本地流通股本推导（1000 手 / 1000 万股 ⇒ 1%）。
        let mut q = quote("SZ000001", 1.0, 100.0, None);
        derive_turnover_pct(&mut q, Some(10_000_000.0));
        let pct = q.turnover_pct.expect("derived turnover");
        assert!((pct - 1.0).abs() < 1e-9);

        // 上游给了 ⇒ **以上游为准**（不拿本地口径覆盖权威值）。
        let mut upstream = quote("SZ000001", 1.0, 100.0, Some(7.5));
        derive_turnover_pct(&mut upstream, Some(10_000_000.0));
        assert_eq!(upstream.turnover_pct, Some(7.5));

        // 股本缺失 ⇒ 留空（界面显示「—」，不编数）。
        let mut missing = quote("SZ000001", 1.0, 100.0, None);
        derive_turnover_pct(&mut missing, None);
        assert_eq!(missing.turnover_pct, None);
    }

    #[test]
    fn the_n_day_change_is_measured_against_the_base_close() {
        let pct = nd_change_pct(11.0, Some(10.0)).expect("nd change");
        assert!((pct - 10.0).abs() < 1e-9);
        assert_eq!(nd_change_pct(11.0, None), None);
        assert_eq!(nd_change_pct(11.0, Some(0.0)), None);
    }
}
