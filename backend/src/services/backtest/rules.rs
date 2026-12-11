//! The A-share price-limit rules and the fee presets — 方案 §8.3.1.
//!
//! ★ **唯一权威**：本仓库曾有两套涨跌停实现 ——
//!   `models/codes.rs::limit_pct`（按板块，**不看 ST**）与
//!   `models/watchlist.rs::limit_ratio`（按板块 + **从股票名称推断 ST**）。
//!   两套口径会给出不同的涨停价，回测的涨跌停拦截随之失真。
//!   现在**都收敛到这里**：`codes.rs` 只留代码格式的解析，
//!   `watchlist.rs` 的价格计算改调本模块。
//!
//! ★ **ST 不许从名称推断**（§8.3.1）：ST 判定只用
//!   `instrument_profile.is_st`。名字里带 ST 是**过去的快照**，
//!   改名、摘帽都会让它失真 —— 而失真直接体现为「涨停价算错」。
//!
//! ★ **缺参考价 → 该日不可交易**（§8.3.1）：不等放行、也不删 bar。
//!   删一根 bar 会把成交顺延到再下一根，`duration_bars` / 净值轴 /
//!   停牌判定全部跟着漂移。正确做法见 [`no_reference_price_bar`]。

use chrono::NaiveDate;

// ============================================================================
// The board.
// ============================================================================

/// The price tick — 0.01 元.
pub const PRICE_TICK: f64 = 0.01;

/// The board a symbol trades on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Board {
    /// 主板 (600/601/603/605/000/001/002) — ±10%。
    Main,
    /// 创业板 (300/301/302) — ±20%（2020-08-24 起）。
    ChiNext,
    /// 科创板 (688/689) — ±20%（2019-07-22 起）。
    Star,
    /// 北交所 (4xxxxx / 8xxxxx / 92xxxx) — ±30%。
    Bse,
    /// ETF / 指数 / 其他 —— **无涨跌幅限制**。
    Other,
}

/// The board of a symbol.
///
/// Accepts every spelling the project uses: the bare ticker (`300285`),
/// the project symbol (`SZ300285`) and the upstream spelling
/// (`300285.SZ`). ★ **只看 6 位数字** —— 直接切前 6 个字符会把
/// `SZ300285` 切成 `SZ3002`，创业板会被当成主板。
pub fn board_of(symbol: &str) -> Board {
    let bare = bare_ticker(symbol);
    match bare.as_bytes() {
        [b'3', b'0', b'0' | b'1' | b'2', ..] => Board::ChiNext,
        [b'6', b'8', b'8' | b'9', ..] => Board::Star,
        [b'8', ..] | [b'4', ..] | [b'9', b'2', ..] => Board::Bse,
        [b'6', ..] | [b'0', ..] => Board::Main,
        _ => Board::Other,
    }
}

/// The 6-digit ticker of any spelling.
fn bare_ticker(symbol: &str) -> String {
    let head = symbol.get(..6).unwrap_or(symbol);
    if head.len() == 6 && head.starts_with(|c: char| c.is_ascii_digit()) {
        return head.to_string();
    }
    // 项目符号 (`SZ300285`) —— 交易所前缀后才是 6 位数字。
    if symbol.len() >= 8 && !symbol.starts_with(|c: char| c.is_ascii_digit()) {
        if let Some(rest) = symbol.get(2..8) {
            if rest.chars().all(|c| c.is_ascii_digit()) {
                return rest.to_string();
            }
        }
    }
    // 上游写法 (`300285.SZ`) —— 前 6 位就是数字。
    symbol.chars().take(6).collect()
}

/// The board's ordinary daily price-limit ratio.
///
/// `None` for ETF / index — those have no price limit at all.
pub fn board_ratio(board: Board) -> Option<f64> {
    match board {
        Board::Main => Some(0.10),
        Board::ChiNext | Board::Star => Some(0.20),
        Board::Bse => Some(0.30),
        Board::Other => None,
    }
}

// ============================================================================
// The dates the rules changed on.
// ============================================================================

/// The date the registration system took effect on each board.
///
/// ★ 注册制新股上市初期**无涨跌幅限制**，但这条只在该板注册制生效
///   **之后**的新股上成立 —— 生效日之前上市的股票不适用。
const REGISTRATION_EFFECTIVE: &[(Board, (i32, u32, u32))] = &[
    (Board::Star, (2019, 7, 22)),
    (Board::ChiNext, (2020, 8, 24)),
    (Board::Bse, (2021, 11, 15)),
    (Board::Main, (2023, 4, 10)),
];

/// The date the main board's ST limit was raised from ±5% to ±10%.
const ST_UNIFIED_FROM: (i32, u32, u32) = (2026, 7, 6);

/// The number of trading days without a price limit after the listing.
fn no_limit_days(board: Board) -> usize {
    match board {
        // 主板 / 创业板 / 科创板：前 5 个交易日
        Board::Main | Board::ChiNext | Board::Star => 5,
        // 北交所：首日
        Board::Bse => 1,
        Board::Other => 0,
    }
}

/// The date the registration system took effect on the board.
fn registration_effective(board: Board) -> Option<NaiveDate> {
    REGISTRATION_EFFECTIVE
        .iter()
        .find(|(b, _)| *b == board)
        .and_then(|(_, (y, m, d))| NaiveDate::from_ymd_opt(*y, *m, *d))
}

/// The daily price-limit ratio of one symbol on one trade date.
///
/// * `is_st` — from `instrument_profile.is_st`. ★ **不要**从名称推断。
/// * `listing_date` — the listing date; `None` means「上市日不可知」
///   → 新股窗口按 **0** 处理（§8.3.1）。
/// * `trading_day_index` — the number of trading days since the listing
///   (0 = the listing day). `None` means「不可数」→ 按有涨跌幅限制处理。
///
/// `None` means **no price limit at all** (ETF / index) — the caller must
/// then leave the limit columns empty rather than inventing a price.
pub fn limit_ratio(
    symbol: &str,
    is_st: bool,
    listing_date: Option<NaiveDate>,
    trade_date: NaiveDate,
    trading_day_index: Option<usize>,
) -> Option<f64> {
    let board = board_of(symbol);
    let base = board_ratio(board)?;

    // A fresh listing inside the registration-system window → no limit.
    if let Some(listing) = listing_date {
        if trade_date >= listing {
            let effective = registration_effective(board);
            let gated = effective.map(|eff| trade_date >= eff).unwrap_or(false);
            let days = no_limit_days(board);
            if gated && days > 0 {
                if let Some(index) = trading_day_index {
                    if index < days {
                        return None;
                    }
                }
            }
        }
    }

    // ST：主板 ±5%（2026-07-06 前）→ 之后与主板同为 ±10%。
    if is_st && board == Board::Main {
        let unified =
            NaiveDate::from_ymd_opt(ST_UNIFIED_FROM.0, ST_UNIFIED_FROM.1, ST_UNIFIED_FROM.2)
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 7, 6).expect("valid date"));
        return Some(if trade_date < unified { 0.05 } else { base });
    }

    Some(base)
}

// ============================================================================
// The prices.
// ============================================================================

/// Round a price to the tick — **整数分半进位**.
///
/// ★ `f64::round` 是「四舍五入、远离零」，对正数即**半进位**：
///   `10.005 → 10.01`。涨停价必须用它而不是 `floor`/`trunc` ——
///   截断会让涨停价比真实价低一分钱，**永远封不上板**。
pub fn round_to_tick(price: f64) -> f64 {
    if !price.is_finite() {
        return price;
    }
    (price / PRICE_TICK).round() * PRICE_TICK
}

/// The limit-up price — `reference × (1 + ratio)`, rounded to the tick.
///
/// `None` when the reference price is missing or non-positive — the caller
/// must then treat the day as **not tradable**（§8.3.1）.
pub fn limit_up_price(reference: Option<f64>, ratio: f64) -> Option<f64> {
    let reference = reference?;
    if !reference.is_finite() || reference <= 0.0 {
        return None;
    }
    Some(round_to_tick(reference * (1.0 + ratio)))
}

/// The limit-down price — the mirror image of [`limit_up_price`].
pub fn limit_down_price(reference: Option<f64>, ratio: f64) -> Option<f64> {
    let reference = reference?;
    if !reference.is_finite() || reference <= 0.0 {
        return None;
    }
    Some(round_to_tick(reference * (1.0 - ratio)))
}

/// The limit-up price of one symbol on one trade date — the **ordinary**
/// rule (no new-share window: the listing date is not known here).
///
/// This is the shape the display paths use (the watchlist row's
/// `limit_up_price`). The backtest's data layer uses [`limit_ratio`]
/// directly because it knows the listing date and the trading-day index.
pub fn limit_up_price_for(
    symbol: &str,
    is_st: bool,
    trade_date: NaiveDate,
    reference: Option<f64>,
) -> Option<f64> {
    let ratio = limit_ratio(symbol, is_st, None, trade_date, None)?;
    limit_up_price(reference, ratio)
}

/// The limit-down price of one symbol on one trade date — the mirror of
/// [`limit_up_price_for`].
pub fn limit_down_price_for(
    symbol: &str,
    is_st: bool,
    trade_date: NaiveDate,
    reference: Option<f64>,
) -> Option<f64> {
    let ratio = limit_ratio(symbol, is_st, None, trade_date, None)?;
    limit_down_price(reference, ratio)
}

/// The bar to use when the reference price is missing.
///
/// ★ §8.3.1「缺参考价 → 该日不可交易」：**不删 bar、不放行**。
///   把 `limit_up` 置为**当日 low**、`limit_down` 置为**当日 high** →
///   strict 模式下买单被钳到 `low ≥ limit_up − half_tick`、卖单被钳到
///   `high ≤ limit_down + half_tick`，**双向必然拦死**。
///   bar 序列保持不变 —— 删一根会把成交顺延到再下一根，整条时间轴跟着漂。
pub fn no_reference_price_bar(high: f64, low: f64) -> (Option<f64>, Option<f64>) {
    (Some(low), Some(high))
}

// ============================================================================
// The fee presets — 按 venue 分解（§8.3.1）。
// ============================================================================

/// The venue a symbol trades on — the fee table is per venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Venue {
    /// 上海 / 深圳。
    Main,
    /// 北京证券交易所。
    Bse,
}

/// The venue of a symbol.
pub fn venue_of(symbol: &str) -> Venue {
    match board_of(symbol) {
        Board::Bse => Venue::Bse,
        _ => Venue::Main,
    }
}

/// One venue's fee preset.
///
/// ★ AKQuant **没有**经手费与监管费这两项（§8.3.1），所以它们被
///   **合并进** `commission_rate` 喂给引擎；但**分解明细仍然按 venue 存**
///   —— 否则没法解释「为什么北交所的费率不一样」。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeePreset {
    /// The broker commission rate (双边).
    pub broker_commission: f64,
    /// The exchange handling fee (经手费, 双边).
    pub handling_fee: f64,
    /// The regulatory fee (监管费, 双边).
    pub regulatory_fee: f64,
    /// The stamp tax (印花税, **卖出单边**).
    pub stamp_tax: f64,
    /// The transfer fee (过户费, 双边).
    pub transfer_fee: f64,
    /// The minimum commission per order.
    pub min_commission: f64,
}

impl FeePreset {
    /// The rate the engine charges — broker + handling + regulatory.
    ///
    /// ★ AKQuant 的 `commission_rate` 是**一笔**费率；经手费与监管费
    ///   没有独立参数，必须合并进来。
    pub fn commission_rate(&self) -> f64 {
        self.broker_commission + self.handling_fee + self.regulatory_fee
    }
}

/// The fee preset of one venue.
pub fn fee_preset(venue: Venue) -> FeePreset {
    match venue {
        Venue::Main => FeePreset {
            broker_commission: 0.00025,
            handling_fee: 0.0000341,
            regulatory_fee: 0.00002,
            // 印花税 0.0005 自 2023-08-28 起（此前 0.001）——
            // AKQuant 的费用参数**没有生效日期概念**，按运行区间末日取档，
            // 并把「费用不随时间变化」写进 limitations（§8.3.2）。
            stamp_tax: 0.0005,
            transfer_fee: 0.00001,
            min_commission: 5.0,
        },
        Venue::Bse => FeePreset {
            broker_commission: 0.00025,
            // 北交所经手费是沪深的 3.7 倍
            handling_fee: 0.000125,
            regulatory_fee: 0.0,
            stamp_tax: 0.0005,
            transfer_fee: 0.00001,
            min_commission: 5.0,
        },
    }
}

// ============================================================================
// Tests.
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::codes;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn the_board_is_the_same_for_every_spelling() {
        for spelling in ["300433", "SZ300433", "300433.SZ"] {
            assert_eq!(board_of(spelling), Board::ChiNext, "{spelling}");
        }
        for spelling in ["688981", "SH688981", "688981.SH"] {
            assert_eq!(board_of(spelling), Board::Star, "{spelling}");
        }
        for spelling in ["430047", "BJ430047", "430047.BJ"] {
            assert_eq!(board_of(spelling), Board::Bse, "{spelling}");
        }
        for spelling in ["600519", "SH600519", "600519.SH"] {
            assert_eq!(board_of(spelling), Board::Main, "{spelling}");
        }
    }

    #[test]
    fn an_etf_has_no_price_limit() {
        assert_eq!(board_of("SH510170"), Board::Other);
        assert_eq!(
            limit_ratio("SH510170", false, None, d(2024, 1, 2), None),
            None
        );
    }

    #[test]
    fn the_board_ratio_is_the_ordinary_one() {
        assert_eq!(
            limit_ratio("SH600519", false, None, d(2024, 1, 2), None),
            Some(0.10)
        );
        assert_eq!(
            limit_ratio("SZ300750", false, None, d(2024, 1, 2), None),
            Some(0.20)
        );
        assert_eq!(
            limit_ratio("BJ830001", false, None, d(2024, 1, 2), None),
            Some(0.30)
        );
    }

    #[test]
    fn st_comes_from_the_flag_not_from_the_name() {
        // 2026-07-06 之前：主板 ST ±5%
        assert_eq!(
            limit_ratio("SH600519", true, None, d(2026, 7, 3), None),
            Some(0.05)
        );
        // 之后：与主板同为 ±10%
        assert_eq!(
            limit_ratio("SH600519", true, None, d(2026, 7, 6), None),
            Some(0.10)
        );
        // 非 ST 不受影响
        assert_eq!(
            limit_ratio("SH600519", false, None, d(2026, 7, 3), None),
            Some(0.10)
        );
    }

    #[test]
    fn a_fresh_listing_has_no_limit_inside_the_registration_window() {
        let listing = d(2024, 1, 2);
        // 上市当日与之后 4 个交易日（共 5 个）无涨跌幅限制
        for index in 0..5 {
            assert_eq!(
                limit_ratio("SH600519", false, Some(listing), d(2024, 1, 2), Some(index)),
                None,
                "index {index}"
            );
        }
        // 第 6 个交易日恢复
        assert_eq!(
            limit_ratio("SH600519", false, Some(listing), d(2024, 1, 2), Some(5)),
            Some(0.10)
        );
    }

    #[test]
    fn the_bse_window_is_the_first_day_only() {
        let listing = d(2024, 1, 2);
        assert_eq!(
            limit_ratio("BJ830001", false, Some(listing), d(2024, 1, 2), Some(0)),
            None
        );
        assert_eq!(
            limit_ratio("BJ830001", false, Some(listing), d(2024, 1, 3), Some(1)),
            Some(0.30)
        );
    }

    #[test]
    fn the_window_is_gated_by_the_registration_effective_date() {
        // 创业板注册制 2020-08-24 生效 —— 之前上市的新股不适用。
        let listing = d(2020, 1, 2);
        assert_eq!(
            limit_ratio("SZ300750", false, Some(listing), d(2020, 1, 3), Some(0)),
            Some(0.20)
        );
        // 生效之后上市的新股适用
        let listing = d(2021, 1, 2);
        assert_eq!(
            limit_ratio("SZ300750", false, Some(listing), d(2021, 1, 4), Some(0)),
            None
        );
    }

    #[test]
    fn a_missing_listing_date_means_no_window() {
        // §8.3.1：「listing_date 缺失 → 窗口 0」
        assert_eq!(
            limit_ratio("SH600519", false, None, d(2024, 1, 2), Some(0)),
            Some(0.10)
        );
    }

    #[test]
    fn the_limit_price_rounds_half_up_to_the_cent() {
        // 10.005 → 10.01（半进位），不是 10.00。
        assert_eq!(round_to_tick(10.005), 10.01);
        assert_eq!(round_to_tick(10.004), 10.00);
        // 16.60 × 1.1 = 18.26
        assert_eq!(limit_up_price(Some(16.60), 0.10), Some(18.26));
        assert_eq!(limit_down_price(Some(16.60), 0.10), Some(14.94));
    }

    #[test]
    fn a_missing_reference_price_has_no_limit_price() {
        assert_eq!(limit_up_price(None, 0.10), None);
        assert_eq!(limit_up_price(Some(0.0), 0.10), None);
        assert_eq!(limit_down_price(Some(-1.0), 0.10), None);
    }

    #[test]
    fn the_no_reference_bar_blocks_both_sides() {
        let (limit_up, limit_down) = no_reference_price_bar(11.0, 9.0);
        // 涨停价 = 当日 low → 买单被钳死（买价 ≥ low 不成立）
        assert_eq!(limit_up, Some(9.0));
        // 跌停价 = 当日 high → 卖单被钳死
        assert_eq!(limit_down, Some(11.0));
    }

    #[test]
    fn the_bse_costs_more_than_than_the_main_venue() {
        let main = fee_preset(Venue::Main);
        let bse = fee_preset(Venue::Bse);
        assert!(bse.commission_rate() > main.commission_rate());
        // 分解明细仍然按 venue 存 —— 否则解释不了「为什么北交所不一样」
        assert_eq!(main.handling_fee, 0.0000341);
        assert_eq!(bse.handling_fee, 0.000125);
        assert_eq!(main.stamp_tax, 0.0005);
        assert_eq!(main.min_commission, 5.0);
    }

    #[test]
    fn the_venue_follows_the_board() {
        assert_eq!(venue_of("SH600519"), Venue::Main);
        assert_eq!(venue_of("SZ300750"), Venue::Main);
        assert_eq!(venue_of("BJ830001"), Venue::Bse);
    }

    #[test]
    fn the_legacy_code_helper_agrees_with_the_board() {
        // `models::codes::limit_pct` 是代码格式的解析，不含 ST 与新股窗口；
        // 板块那一层必须与 rules.rs 一致（收敛的两套实现不许分叉）。
        assert_eq!(codes::limit_pct("300433"), 20.0);
        assert_eq!(board_ratio(board_of("300433")).unwrap() * 100.0, 20.0);
        assert_eq!(codes::limit_pct("688981"), 20.0);
        assert_eq!(board_ratio(board_of("688981")).unwrap() * 100.0, 20.0);
        assert_eq!(codes::limit_pct("430047"), 30.0);
        assert_eq!(board_ratio(board_of("430047")).unwrap() * 100.0, 30.0);
        assert_eq!(codes::limit_pct("600519"), 10.0);
        assert_eq!(board_ratio(board_of("600519")).unwrap() * 100.0, 10.0);
    }
}
