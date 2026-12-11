//! 复权视图 —— raw / hfq / qfq 三档,qfq 按**显式锚点**计算。
//!
//! 数据契约(方案 §9.1 / §8.3):
//!
//! - 库里存**事件行**:provider 给的是**单事件比值** `ex_factor`(> 1 表示
//!   现金分红),累积链 `cum_factor`(后复权累积,与锚点无关)由消费方按
//!   事件顺序连乘得出;
//! - `hfq = raw × cum_factor(当日)`;
//! - `qfq = raw × cum_factor(当日) / cum_factor(锚点)`,锚点默认 = 区间末;
//! - **成交价与费用一律用原始价** —— 信号用连续价,成交用交易所原价。
//!
//! ★ 为什么 qfq 必须带锚点:同一批 bars 换锚点,前复权价就不同。锚点不进
//!   `lock_hash` 就无法复现(方案 §14 的「qfq 依赖锚点」风险行)。

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::market::{AdjFactorRecord, AdjFactorUpsert, PriceBasis};
use crate::repositories;

/// 累积因子连乘会积累舍入误差,比值校验用相对容差。
const RATIO_TOLERANCE: f64 = 1e-9;

/// 一条除权事件(服务层的输入形态)。
#[derive(Debug, Clone, PartialEq)]
pub struct AdjEvent {
    pub trade_date: NaiveDate,
    /// The per-event ratio (> 1.0 for a cash dividend).
    pub ex_factor: f64,
}

/// 复权链上的错误。
#[derive(Debug, Clone, PartialEq)]
pub enum PriceError {
    /// ex_factor 非法(<= 0 或非有限)。
    InvalidFactor {
        code: String,
        trade_date: NaiveDate,
        ex_factor: f64,
    },
    /// 累积链与单事件比值不自洽:相邻 cum_factor 之比 != ex_factor。
    InconsistentChain {
        code: String,
        trade_date: NaiveDate,
        expected: f64,
        actual: f64,
    },
    /// provider 丢了事件 —— 累积链少乘一段,这只标的的复权价**不可信**。
    DroppedEvents { code: String, dropped: i64 },
    /// qfq 需要锚点,但调用方没给。
    MissingAnchor { code: String },
}

impl std::fmt::Display for PriceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFactor {
                code,
                trade_date,
                ex_factor,
            } => write!(
                f,
                "{code} {trade_date} 的除权比值非法: {ex_factor}(必须 > 0 且有限)"
            ),
            Self::InconsistentChain {
                code,
                trade_date,
                expected,
                actual,
            } => write!(
                f,
                "{code} {trade_date} 的累积因子不自洽: 期望比值 {expected},实际 {actual}"
            ),
            Self::DroppedEvents { code, dropped } => write!(
                f,
                "{code} 有 {dropped} 个除权事件被上游丢弃,复权链不完整,拒绝给出复权价"
            ),
            Self::MissingAnchor { code } => write!(f, "{code} 的前复权缺少锚点日期"),
        }
    }
}

impl std::error::Error for PriceError {}

impl PriceError {
    /// Map onto the app error contract.
    ///
    /// - 链条不完整 / 事件缺失 → `data.insufficient`(409):这是**数据没同步全**,
    ///   用户可以重试或换区间,不是服务炸了。
    /// - 比值非法 / 链不自洽 / 缺锚点 → `Internal`:这些是**写侧或调用方的 bug**,
    ///   伪装成 409 会让人以为「再同步一次就好了」。
    pub fn into_app_error(self) -> AppError {
        match self {
            Self::DroppedEvents { .. } => AppError::DataInsufficient(self.to_string()),
            other => AppError::Internal(other.to_string()),
        }
    }
}

/// One instrument's corporate-action chain.
///
/// The chain is **the** authority for the adjusted prices: it owns the
/// cumulative factors, and it re-derives them from the single-event
/// ratios so a corrupted row can never pass silently.
#[derive(Debug, Clone)]
pub struct AdjChain {
    code: String,
    /// (trade_date, ex_factor, cum_factor) — date ascending.
    events: Vec<(NaiveDate, f64, f64)>,
}

impl AdjChain {
    /// Build a chain from single-event ratios.
    ///
    /// The cumulative factor of the *i*-th event is the product of every
    /// `ex_factor` up to and including it — so the chain is independent
    /// of any anchor (that is what makes `hfq` anchor-free).
    pub fn build(code: impl Into<String>, mut events: Vec<AdjEvent>) -> Result<Self, PriceError> {
        let code = code.into();
        events.sort_by_key(|e| e.trade_date);

        let mut built: Vec<(NaiveDate, f64, f64)> = Vec::with_capacity(events.len());
        let mut cum = 1.0f64;
        for ev in events {
            if !ev.ex_factor.is_finite() || ev.ex_factor <= 0.0 {
                return Err(PriceError::InvalidFactor {
                    code: code.clone(),
                    trade_date: ev.trade_date,
                    ex_factor: ev.ex_factor,
                });
            }
            cum *= ev.ex_factor;
            built.push((ev.trade_date, ev.ex_factor, cum));
        }
        Ok(Self {
            code,
            events: built,
        })
    }

    /// Rebuild a chain from stored rows and **verify** the stored
    /// cumulative factors against the re-derived ones.
    ///
    /// A stored `cum_factor` that does not match the product of the
    /// single-event ratios means the chain was written by something else
    /// (or was corrupted) — every adjusted price after that event would
    /// be wrong, so we refuse instead of serving plausible numbers
    /// (方案 §12.2 场景 17)。
    pub fn from_records(records: &[AdjFactorRecord]) -> Result<Self, PriceError> {
        let code = records.first().map(|r| r.code.clone()).unwrap_or_default();
        let events: Vec<AdjEvent> = records
            .iter()
            .map(|r| AdjEvent {
                trade_date: r.trade_date,
                ex_factor: r.ex_factor,
            })
            .collect();
        let chain = Self::build(code.clone(), events)?;

        // 库里的 cum_factor 必须等于「按单事件比值重算」的结果。
        // 不等就说明这一行是别的写路径留下的、或者被改坏了 —— 之后每一个
        // 复权价都是错的,所以宁可报错也不给数字。
        for (stored, (_, _, derived)) in records.iter().zip(chain.events.iter()) {
            if !close_ratio(stored.cum_factor, *derived) {
                return Err(PriceError::InconsistentChain {
                    code: code.clone(),
                    trade_date: stored.trade_date,
                    expected: *derived,
                    actual: stored.cum_factor,
                });
            }
        }
        // 链自身的规则: cum[i] / cum[i-1] == ex[i]
        for i in 1..chain.events.len() {
            let (_, ex_i, cum_i) = chain.events[i];
            let (_, _, cum_prev) = chain.events[i - 1];
            let actual = cum_i / cum_prev;
            if !close_ratio(actual, ex_i) {
                return Err(PriceError::InconsistentChain {
                    code: code.clone(),
                    trade_date: chain.events[i].0,
                    expected: ex_i,
                    actual,
                });
            }
        }
        Ok(chain)
    }

    /// The instrument this chain belongs to.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The events (date, ex_factor, cum_factor) in date order.
    pub fn events(&self) -> &[(NaiveDate, f64, f64)] {
        &self.events
    }

    /// The cumulative factor in force on `date`.
    ///
    /// 1.0 before the first event — an instrument that never had a
    /// corporate action needs no adjustment at all.
    pub fn factor_at(&self, date: NaiveDate) -> f64 {
        let mut factor = 1.0f64;
        for (trade_date, _, cum) in &self.events {
            if *trade_date <= date {
                factor = *cum;
            } else {
                break;
            }
        }
        factor
    }

    /// The back-adjusted (hfq) price — anchor free.
    pub fn hfq(&self, raw: f64, date: NaiveDate) -> f64 {
        raw * self.factor_at(date)
    }

    /// The forward-adjusted (qfq) price — **depends on the anchor**.
    pub fn qfq(&self, raw: f64, date: NaiveDate, anchor: NaiveDate) -> f64 {
        let anchor_factor = self.factor_at(anchor);
        if anchor_factor == 0.0 {
            return raw;
        }
        raw * self.factor_at(date) / anchor_factor
    }

    /// Project one raw price into the requested basis.
    pub fn price(
        &self,
        basis: PriceBasis,
        raw: f64,
        date: NaiveDate,
        anchor: Option<NaiveDate>,
    ) -> Result<f64, PriceError> {
        match basis {
            PriceBasis::Raw => Ok(raw),
            PriceBasis::Hfq => Ok(self.hfq(raw, date)),
            PriceBasis::Qfq => {
                let anchor = anchor.ok_or_else(|| PriceError::MissingAnchor {
                    code: self.code.clone(),
                })?;
                Ok(self.qfq(raw, date, anchor))
            }
        }
    }

    /// The rows to persist for this chain.
    pub fn upserts(&self) -> Vec<AdjFactorUpsert> {
        self.events
            .iter()
            .map(|(trade_date, ex_factor, cum_factor)| AdjFactorUpsert {
                trade_date: *trade_date,
                ex_factor: *ex_factor,
                cum_factor: *cum_factor,
            })
            .collect()
    }
}

/// Relative comparison of two ratios.
fn close_ratio(a: f64, b: f64) -> bool {
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() / scale <= RATIO_TOLERANCE
}

/// Load one instrument's chain from the local store.
///
/// The sync audit is checked **first**: when the provider dropped events,
/// the stored chain is missing a link and every adjusted price after that
/// date is wrong — we refuse instead of quietly serving them
/// (方案 §12.2 场景 17)。
pub async fn load_chain(db: &PgPool, code: &str) -> AppResult<AdjChain> {
    let dropped = repositories::adj_factor::dropped_total(db, code).await?;
    if dropped > 0 {
        return Err(PriceError::DroppedEvents {
            code: code.to_string(),
            dropped,
        }
        .into_app_error());
    }
    let records = repositories::adj_factor::load_events(db, code, None, None).await?;
    AdjChain::from_records(&records).map_err(PriceError::into_app_error)
}

/// Project a price series into the requested basis.
///
/// `rows` are (date, raw price) pairs. The anchor defaults to the last
/// date of the series — the same default as `RunSpec.price_anchor_date`
/// (方案 §8.2)。
pub async fn project(
    db: &PgPool,
    code: &str,
    basis: PriceBasis,
    rows: &[(NaiveDate, f64)],
    anchor: Option<NaiveDate>,
) -> AppResult<Vec<f64>> {
    let chain = load_chain(db, code).await?;
    let anchor = anchor.or_else(|| rows.last().map(|(d, _)| *d));
    let mut out = Vec::with_capacity(rows.len());
    for (date, raw) in rows {
        out.push(
            chain
                .price(basis, *raw, *date, anchor)
                .map_err(PriceError::into_app_error)?,
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain() -> AdjChain {
        // 两次除权:1.1 与 1.05 → 累积 1.1 / 1.155
        AdjChain::build(
            "600519",
            vec![
                AdjEvent {
                    trade_date: NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
                    ex_factor: 1.05,
                },
                AdjEvent {
                    trade_date: NaiveDate::from_ymd_opt(2024, 3, 20).unwrap(),
                    ex_factor: 1.1,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn cumulative_factor_is_the_product_of_the_event_ratios() {
        let c = chain();
        let d1 = NaiveDate::from_ymd_opt(2024, 1, 10).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2024, 3, 20).unwrap();
        let after = NaiveDate::from_ymd_opt(2024, 4, 1).unwrap();

        assert!((c.factor_at(d1) - 1.05).abs() < 1e-12);
        assert!((c.factor_at(d2) - 1.155).abs() < 1e-12);
        // 没有新事件时, 累积因子保持不变(不是回到 1)。
        assert!((c.factor_at(after) - 1.155).abs() < 1e-12);
        // 首个事件之前没有除权 → 因子是 1。
        let before = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        assert!((c.factor_at(before) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn adjacent_cumulative_ratios_equal_the_single_event_ratio() {
        let c = chain();
        let events = c.events();
        assert_eq!(events.len(), 2);
        for i in 1..events.len() {
            let ratio = events[i].2 / events[i - 1].2;
            assert!(
                close_ratio(ratio, events[i].1),
                "cum ratio {ratio} != ex_factor {}",
                events[i].1
            );
        }
    }

    #[test]
    fn hfq_is_raw_times_the_cumulative_factor() {
        let c = chain();
        let d = NaiveDate::from_ymd_opt(2024, 4, 1).unwrap();
        assert!((c.hfq(100.0, d) - 115.5).abs() < 1e-9);
    }

    #[test]
    fn qfq_anchor_times_cumulative_factor_equals_hfq() {
        // 验收口径:qfq(anchor) × cum_factor(anchor) == hfq(anchor)
        let c = chain();
        let anchor = NaiveDate::from_ymd_opt(2024, 4, 1).unwrap();
        let raw = 100.0;
        let qfq = c.qfq(raw, anchor, anchor);
        let hfq = c.hfq(raw, anchor);
        assert!((qfq * c.factor_at(anchor) - hfq).abs() < 1e-9);
    }

    #[test]
    fn qfq_anchors_are_self_consistent() {
        // qfq(t) = raw(t) × c(t) / c(anchor) ⇒ 同一原始价下
        //   qfq(a) / qfq(b) == c(a) / c(b)   (锚点约掉了)
        // ★ 方案 §12.1 初稿把这个关系写反了(cum(b)/cum(a)),实现时按这里来。
        let c = chain();
        let d1 = NaiveDate::from_ymd_opt(2024, 1, 10).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2024, 3, 20).unwrap();
        let raw = 100.0;
        let qfq_d1 = c.qfq(raw, d1, d2);
        let qfq_d2 = c.qfq(raw, d2, d2);
        let expected = c.factor_at(d1) / c.factor_at(d2);
        assert!((qfq_d1 / qfq_d2 - expected).abs() < 1e-9);
        // 换锚点, 两个价同比例变化 —— 比例不变。
        let qfq_d1_other = c.qfq(raw, d1, d1);
        let qfq_d2_other = c.qfq(raw, d2, d1);
        assert!((qfq_d1_other / qfq_d2_other - expected).abs() < 1e-9);
    }

    #[test]
    fn qfq_requires_an_anchor() {
        let c = chain();
        let d = NaiveDate::from_ymd_opt(2024, 4, 1).unwrap();
        assert_eq!(
            c.price(PriceBasis::Qfq, 10.0, d, None).unwrap_err(),
            PriceError::MissingAnchor {
                code: "600519".to_string()
            }
        );
        // raw 档永远不需要锚点。
        assert_eq!(c.price(PriceBasis::Raw, 10.0, d, None).unwrap(), 10.0);
    }

    #[test]
    fn invalid_ratio_is_rejected_instead_of_producing_a_nan() {
        let err = AdjChain::build(
            "600519",
            vec![AdjEvent {
                trade_date: NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
                ex_factor: 0.0,
            }],
        )
        .unwrap_err();
        assert!(matches!(err, PriceError::InvalidFactor { .. }));
    }

    #[test]
    fn stored_cumulative_factor_must_match_the_derived_one() {
        // 库里存了一条被改坏的 cum_factor → 拒绝,而不是拿它算价。
        let records = vec![AdjFactorRecord {
            code: "600519".to_string(),
            trade_date: NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
            ex_factor: 1.05,
            cum_factor: 9.99,
            source: "tickflow".to_string(),
        }];
        let err = AdjChain::from_records(&records).unwrap_err();
        assert!(matches!(err, PriceError::InconsistentChain { .. }));
    }

    #[test]
    fn dropped_events_map_to_data_insufficient() {
        let err = PriceError::DroppedEvents {
            code: "600519".to_string(),
            dropped: 2,
        }
        .into_app_error();
        assert_eq!(err.code(), "data.insufficient");
        assert_eq!(err.status().as_u16(), 409);
    }
}
