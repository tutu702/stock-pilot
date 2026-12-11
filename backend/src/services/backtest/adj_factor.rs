//! 除权因子同步 —— 把上游的**单事件比值**变成可复现的复权链。
//!
//! 流程(方案 §9.1 / §13 M1):
//!
//! 1. 从上游取 `adj_factors`(一批一批地取);
//! 2. 按标的分组,**与库里已有事件合并**(而不是覆盖)—— 上游可能只给一段
//!    窗口,覆盖会把历史事件抹掉,累积链一变,所有历史复权价都跟着变;
//! 3. 按事件顺序连乘出 `cum_factor`,写 `adj_factor`;
//! 4. 写 `adj_factor_sync_log`:上游**丢掉**的事件必须记账 —— 丢掉一条 =
//!    累积链少乘一段,之后的复权价全错,而库里看起来「有数据」;
//! 5. bump `dataset_revision` —— 复权链变了,缓存键与单飞键都要跟着变。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::adapters::provider::Dataset;
use crate::error::AppResult;
use crate::models::market::{AdjFactorDrop, AdjFactorRecord, AdjFactorRow, AdjSyncLogEntry};
use crate::repositories;
use crate::services::backtest::price::{AdjChain, AdjEvent};
use crate::services::data_source::DataSourceResolver;

/// How many instruments one upstream batch call carries.
const BATCH_SIZE: usize = 100;

/// What one sync run changed.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AdjSyncSummary {
    /// Instruments whose chain was rewritten.
    pub codes: usize,
    /// Events written.
    pub events: usize,
    /// Events the upstream dropped (still missing a factor).
    pub dropped: usize,
}

/// Sync the corporate-action factors of every instrument we track.
pub async fn sync_once(db: &PgPool, resolver: &DataSourceResolver) -> AppResult<AdjSyncSummary> {
    let Some(source) = resolver.resolve(Dataset::AdjFactor).await else {
        tracing::warn!("没有数据源能提供除权因子 —— 复权链保持原样");
        return Ok(AdjSyncSummary::default());
    };
    let source_name = source.name().to_string();

    let codes = tracked_codes(db).await?;
    if codes.is_empty() {
        return Ok(AdjSyncSummary::default());
    }

    // Pull the factors. One failed batch must not throw away the batches
    // that already succeeded — otherwise a single flaky upstream call
    // freezes the whole store on its last good day.
    let mut rows: Vec<AdjFactorRow> = Vec::new();
    let mut drops: Vec<AdjFactorDrop> = Vec::new();
    for chunk in codes.chunks(BATCH_SIZE) {
        match source.adj_factors(chunk).await {
            Ok(batch) => {
                rows.extend(batch.rows);
                drops.extend(batch.dropped);
            }
            Err(e) => {
                tracing::warn!(err = %e, "除权因子批次失败 —— 同步继续");
            }
        }
    }

    let mut summary = AdjSyncSummary::default();
    for (code, events) in group_by_code(rows) {
        match write_chain(db, &code, &source_name, events).await {
            Ok((written, code_drops)) => {
                summary.codes += 1;
                summary.events += written;
                summary.dropped += code_drops;
            }
            Err(e) => {
                tracing::warn!(err = %e, code = %code, "除权因子落库失败 —— 同步继续");
            }
        }
    }

    // The upstream drops are recorded per code — the loader refuses to
    // serve adjusted prices for a code whose chain is missing a link.
    for drop in drops {
        let entry = AdjSyncLogEntry {
            code: drop.code.clone(),
            events_total: 0,
            events_emitted: 0,
            events_dropped: 1,
            dropped_reasons: vec![drop],
            source: source_name.clone(),
        };
        if let Err(e) = repositories::adj_factor::record_sync_log(db, &entry).await {
            tracing::warn!(err = %e, "除权因子审计写入失败");
        }
    }

    // The chain changed → the cache keys and the single-flight keys have
    // to change with it.
    repositories::dataset_revision::bump(
        db,
        repositories::dataset_revision::ADJ_FACTOR,
        "adj_factor_sync",
    )
    .await?;

    Ok(summary)
}

/// The instruments we track — the codes that already have daily bars.
async fn tracked_codes(db: &PgPool) -> AppResult<Vec<String>> {
    let codes: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT code FROM daily_bars ORDER BY code")
            .fetch_all(db)
            .await
            .map_err(|e| crate::error::AppError::Internal(format!("tracked codes: {e}")))?;
    Ok(codes)
}

/// Group the upstream rows by instrument, keeping them date-ordered.
fn group_by_code(rows: Vec<AdjFactorRow>) -> BTreeMap<String, Vec<AdjFactorRow>> {
    let mut grouped: BTreeMap<String, Vec<AdjFactorRow>> = BTreeMap::new();
    for row in rows {
        grouped.entry(row.code.clone()).or_default().push(row);
    }
    grouped
}

/// Merge the upstream events with what is stored, rebuild the chain and
/// write it back.
///
/// Returns (events written, drops recorded for this code).
async fn write_chain(
    db: &PgPool,
    code: &str,
    source: &str,
    upstream: Vec<AdjFactorRow>,
) -> AppResult<(usize, usize)> {
    // Merge instead of replace: the upstream may answer with a partial
    // window, and dropping the older events would silently re-base the
    // cumulative chain (every historical adjusted price would move).
    let stored = repositories::adj_factor::load_events(db, code, None, None).await?;
    let (usable, dropped) = merge_events(code, &stored, &upstream);

    let chain = match AdjChain::build(code, usable) {
        Ok(chain) => chain,
        Err(e) => {
            tracing::warn!(err = %e, code = %code, "除权链构建失败 —— 该标的的复权价保持原样");
            return Ok((0, dropped.len()));
        }
    };

    let upserts = chain.upserts();
    let written = repositories::adj_factor::replace_events(db, code, source, &upserts).await?;

    if !dropped.is_empty() {
        let entry = AdjSyncLogEntry {
            code: code.to_string(),
            events_total: upstream.len() as i32,
            events_emitted: written as i32,
            events_dropped: dropped.len() as i32,
            dropped_reasons: dropped.clone(),
            source: source.to_string(),
        };
        repositories::adj_factor::record_sync_log(db, &entry).await?;
    }

    Ok((written as usize, dropped.len()))
}

/// Merge the stored events with the upstream ones.
///
/// The upstream wins for a date it reports; the dates it does not report
/// keep the stored ratio. Everything that cannot be chained — an
/// unparsable date, a ratio that is not a positive finite number — becomes
/// a **drop** and has to be recorded, because a missing event is a missing
/// link in the cumulative chain.
fn merge_events(
    code: &str,
    stored: &[AdjFactorRecord],
    upstream: &[AdjFactorRow],
) -> (Vec<AdjEvent>, Vec<AdjFactorDrop>) {
    let mut by_date: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    for rec in stored {
        by_date.insert(rec.trade_date, rec.ex_factor);
    }

    let mut dropped: Vec<AdjFactorDrop> = Vec::new();
    for row in upstream {
        match NaiveDate::parse_from_str(&row.trade_date, "%Y-%m-%d") {
            Ok(date) => {
                by_date.insert(date, row.ex_factor);
            }
            Err(_) => {
                // A date we cannot place is an event we cannot chain —
                // it is a drop, and it has to be recorded as one.
                dropped.push(AdjFactorDrop {
                    code: code.to_string(),
                    trade_date: row.trade_date.clone(),
                    reason: "bad_trade_date".to_string(),
                });
            }
        }
    }

    let mut usable: Vec<AdjEvent> = Vec::with_capacity(by_date.len());
    for (trade_date, ex_factor) in by_date {
        if !ex_factor.is_finite() || ex_factor <= 0.0 {
            dropped.push(AdjFactorDrop {
                code: code.to_string(),
                trade_date: trade_date.format("%Y-%m-%d").to_string(),
                reason: "invalid_ex_factor".to_string(),
            });
            continue;
        }
        usable.push(AdjEvent {
            trade_date,
            ex_factor,
        });
    }
    (usable, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::market::AdjFactorRecord;

    fn stored(date: &str, ex_factor: f64) -> AdjFactorRecord {
        AdjFactorRecord {
            code: "600519".to_string(),
            trade_date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            ex_factor,
            cum_factor: 1.0,
            source: "tickflow".to_string(),
        }
    }

    fn upstream(date: &str, ex_factor: f64) -> AdjFactorRow {
        AdjFactorRow {
            code: "600519".to_string(),
            trade_date: date.to_string(),
            ex_factor,
        }
    }

    #[test]
    fn upstream_events_extend_the_stored_chain() {
        let (events, dropped) = merge_events(
            "600519",
            &[stored("2024-01-10", 1.05)],
            &[upstream("2024-03-20", 1.1)],
        );
        assert!(dropped.is_empty());
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].trade_date,
            NaiveDate::from_ymd_opt(2024, 1, 10).unwrap()
        );
        assert_eq!(
            events[1].trade_date,
            NaiveDate::from_ymd_opt(2024, 3, 20).unwrap()
        );
    }

    #[test]
    fn upstream_overwrites_the_stored_ratio_of_the_same_date() {
        // 同一个除权日,上游给了新的比值 → 以新的为准(它更接近真相)。
        let (events, _) = merge_events(
            "600519",
            &[stored("2024-01-10", 1.05)],
            &[upstream("2024-01-10", 1.06)],
        );
        assert_eq!(events.len(), 1);
        assert!((events[0].ex_factor - 1.06).abs() < 1e-12);
    }

    #[test]
    fn unparsable_dates_and_bad_ratios_become_drops() {
        let (events, dropped) = merge_events(
            "600519",
            &[],
            &[
                upstream("not-a-date", 1.05),
                upstream("2024-01-10", 0.0),
                upstream("2024-03-20", f64::NAN),
            ],
        );
        assert!(events.is_empty());
        assert_eq!(dropped.len(), 3);
        assert_eq!(dropped[0].reason, "bad_trade_date");
        assert_eq!(dropped[1].reason, "invalid_ex_factor");
        assert_eq!(dropped[2].reason, "invalid_ex_factor");
    }

    #[test]
    fn grouped_rows_keep_every_instrument() {
        let rows = vec![
            AdjFactorRow {
                code: "600519".to_string(),
                trade_date: "2024-01-10".to_string(),
                ex_factor: 1.05,
            },
            AdjFactorRow {
                code: "000001".to_string(),
                trade_date: "2024-02-10".to_string(),
                ex_factor: 1.02,
            },
            AdjFactorRow {
                code: "600519".to_string(),
                trade_date: "2024-03-20".to_string(),
                ex_factor: 1.1,
            },
        ];
        let grouped = group_by_code(rows);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped["600519"].len(), 2);
        assert_eq!(grouped["000001"].len(), 1);
    }
}
