//! Integration tests for the M1 data foundation — the corporate-action
//! chain (`adj_factor`), the sync audit (`adj_factor_sync_log`), the
//! three price views and the dataset revision (`dataset_revision`).
//!
//! Run against a live Postgres:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stock_pilot \
//! cargo test --test adj_factor_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - the events round-trip through the store and the cumulative chain
//!     is self-consistent (`cum_factor[i] / cum_factor[i-1] == ex_factor[i]`)
//!   - the three price views are mutually consistent
//!     (`hfq == raw * cum_factor`, `qfq(anchor) * cum_factor(anchor) == hfq`)
//!   - a dropped corporate action is refused with `data.insufficient`
//!     until a later sync fills the gap
//!   - the dataset revision bumps monotonically

use chrono::NaiveDate;
use sqlx::postgres::PgPoolOptions;

use stock_pilot::models::market::{AdjFactorDrop, AdjFactorUpsert, AdjSyncLogEntry, PriceBasis};
use stock_pilot::repositories;
use stock_pilot::services::backtest::price::{self, AdjChain, AdjEvent};

/// Each test owns its code — they run in parallel and each one
/// deletes its own rows before writing (a shared code made them race
/// on the primary key).
const CODE_ROUND_TRIP: &str = "600001";
const CODE_VIEWS: &str = "600002";
const CODE_DROPPED: &str = "600003";

async fn pool() -> sqlx::PgPool {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to Postgres")
}

/// The three tables the M1 foundation owns.
///
/// They are created here instead of relying on the app boot so the test
/// can run against a database that only has the production schema.
async fn ensure_schema(pool: &sqlx::PgPool) {
    for stmt in [
        "CREATE TABLE IF NOT EXISTS adj_factor (
            code        varchar(8)     NOT NULL,
            trade_date  date           NOT NULL,
            ex_factor   numeric(20,10) NOT NULL,
            cum_factor  numeric(20,10) NOT NULL,
            source      varchar(32)    NOT NULL DEFAULT 'tickflow',
            updated_at  timestamptz    NOT NULL DEFAULT now(),
            PRIMARY KEY (code, trade_date)
        )",
        "CREATE INDEX IF NOT EXISTS idx_adj_factor_date ON adj_factor (trade_date)",
        "CREATE TABLE IF NOT EXISTS adj_factor_sync_log (
            id              bigserial   PRIMARY KEY,
            code            varchar(8)  NOT NULL,
            events_total    int         NOT NULL,
            events_emitted  int         NOT NULL,
            events_dropped  int         NOT NULL,
            dropped_reasons jsonb       NOT NULL DEFAULT '[]'::jsonb,
            source          varchar(32) NOT NULL,
            created_at      timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_adj_factor_sync_log_code
            ON adj_factor_sync_log (code, created_at DESC)",
        "CREATE TABLE IF NOT EXISTS dataset_revision (
            table_name  varchar(32) PRIMARY KEY,
            revision    bigint      NOT NULL DEFAULT 1,
            bumped_at   timestamptz NOT NULL DEFAULT now(),
            bumped_by   varchar(64) NOT NULL DEFAULT ''
        )",
    ] {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .expect("ensure schema");
    }
}

async fn clean(pool: &sqlx::PgPool, code: &str) {
    sqlx::query("DELETE FROM adj_factor WHERE code = $1")
        .bind(code)
        .execute(pool)
        .await
        .ok();
    sqlx::query("DELETE FROM adj_factor_sync_log WHERE code = $1")
        .bind(code)
        .execute(pool)
        .await
        .ok();
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// Two corporate actions: 1.05 then 1.10 → cumulative 1.05 / 1.155.
fn two_events() -> Vec<AdjEvent> {
    vec![
        AdjEvent {
            trade_date: d(2024, 1, 10),
            ex_factor: 1.05,
        },
        AdjEvent {
            trade_date: d(2024, 3, 20),
            ex_factor: 1.10,
        },
    ]
}

#[tokio::test]
#[ignore = "requires live Postgres (set DATABASE_URL and run with --ignored)"]
async fn events_round_trip_and_the_cumulative_chain_is_self_consistent() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    clean(&pool, CODE_ROUND_TRIP).await;

    let chain = AdjChain::build(CODE_ROUND_TRIP, two_events()).unwrap();
    let written = repositories::adj_factor::replace_events(
        &pool,
        CODE_ROUND_TRIP,
        "tickflow",
        &chain.upserts(),
    )
    .await
    .unwrap();
    assert_eq!(written, 2);

    let records = repositories::adj_factor::load_events(&pool, CODE_ROUND_TRIP, None, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].trade_date, d(2024, 1, 10));
    assert_eq!(records[1].trade_date, d(2024, 3, 20));

    // The stored cumulative factor is the product of the single-event ratios.
    assert!((records[0].cum_factor - 1.05).abs() < 1e-9);
    assert!((records[1].cum_factor - 1.155).abs() < 1e-9);
    // Adjacent cumulative ratios equal the single-event ratio.
    let ratio = records[1].cum_factor / records[0].cum_factor;
    assert!((ratio - 1.10).abs() < 1e-9, "ratio was {ratio}");

    // Reloading the stored rows rebuilds the very same chain.
    let reloaded = AdjChain::from_records(&records).unwrap();
    assert!((reloaded.factor_at(d(2024, 3, 20)) - 1.155).abs() < 1e-9);

    // Replacing the events replaces the stored ones (no stale rows).
    repositories::adj_factor::replace_events(&pool, CODE_ROUND_TRIP, "tickflow", &chain.upserts())
        .await
        .unwrap();
    let after = repositories::adj_factor::load_events(&pool, CODE_ROUND_TRIP, None, None)
        .await
        .unwrap();
    assert_eq!(after.len(), 2);

    clean(&pool, CODE_ROUND_TRIP).await;
}

#[tokio::test]
#[ignore = "requires live Postgres (set DATABASE_URL and run with --ignored)"]
async fn the_three_price_views_are_mutually_consistent() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    clean(&pool, CODE_VIEWS).await;

    let chain = AdjChain::build(CODE_VIEWS, two_events()).unwrap();
    repositories::adj_factor::replace_events(&pool, CODE_VIEWS, "tickflow", &chain.upserts())
        .await
        .unwrap();

    // Loaded through the DB, not from the in-memory chain.
    let loaded = price::load_chain(&pool, CODE_VIEWS).await.unwrap();
    let anchor = d(2024, 4, 1);
    let raw = 100.0;

    // hfq == raw * cum_factor(today).
    let hfq = loaded.hfq(raw, anchor);
    assert!((hfq - raw * loaded.factor_at(anchor)).abs() < 1e-9);
    assert!((hfq - 115.5).abs() < 1e-9);

    // qfq(anchor) * cum_factor(anchor) == hfq(anchor).
    let qfq = loaded.qfq(raw, anchor, anchor);
    assert!((qfq * loaded.factor_at(anchor) - hfq).abs() < 1e-9);

    // qfq(a) / qfq(b) == cum_factor(a) / cum_factor(b).
    let a = d(2024, 1, 10);
    let b = d(2024, 3, 20);
    let expected = loaded.factor_at(a) / loaded.factor_at(b);
    let actual = loaded.qfq(raw, a, b) / loaded.qfq(raw, b, b);
    assert!(
        (actual - expected).abs() < 1e-9,
        "actual {actual} expected {expected}"
    );

    // The projection helper applies the same rules to a whole series.
    let rows = vec![(a, raw), (b, raw), (anchor, raw)];
    let raw_view = price::project(&pool, CODE_VIEWS, PriceBasis::Raw, &rows, None)
        .await
        .unwrap();
    assert_eq!(raw_view, vec![raw, raw, raw]);

    let hfq_view = price::project(&pool, CODE_VIEWS, PriceBasis::Hfq, &rows, None)
        .await
        .unwrap();
    assert!((hfq_view[0] - 105.0).abs() < 1e-9);
    assert!((hfq_view[1] - 115.5).abs() < 1e-9);
    assert!((hfq_view[2] - 115.5).abs() < 1e-9);

    // qfq defaults to the last date of the series as the anchor.
    let qfq_view = price::project(&pool, CODE_VIEWS, PriceBasis::Qfq, &rows, None)
        .await
        .unwrap();
    assert!((qfq_view[0] - raw * 1.05 / 1.155).abs() < 1e-9);
    assert!((qfq_view[2] - raw).abs() < 1e-9);

    clean(&pool, CODE_VIEWS).await;
}

#[tokio::test]
#[ignore = "requires live Postgres (set DATABASE_URL and run with --ignored)"]
async fn a_dropped_corporate_action_is_refused_until_the_gap_is_filled() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    clean(&pool, CODE_DROPPED).await;

    let chain = AdjChain::build(CODE_DROPPED, two_events()).unwrap();
    repositories::adj_factor::replace_events(&pool, CODE_DROPPED, "tickflow", &chain.upserts())
        .await
        .unwrap();

    // The upstream dropped one event and said so.
    let drop = AdjFactorDrop {
        code: CODE_DROPPED.to_string(),
        trade_date: "2024-06-01".to_string(),
        reason: "no_prev_close".to_string(),
    };
    repositories::adj_factor::record_sync_log(
        &pool,
        &AdjSyncLogEntry {
            code: CODE_DROPPED.to_string(),
            events_total: 3,
            events_emitted: 2,
            events_dropped: 1,
            dropped_reasons: vec![drop],
            source: "fuyao".to_string(),
        },
    )
    .await
    .unwrap();

    // The chain is missing a link → the loader refuses to serve it.
    assert_eq!(
        repositories::adj_factor::dropped_total(&pool, CODE_DROPPED)
            .await
            .unwrap(),
        1
    );
    let err = price::load_chain(&pool, CODE_DROPPED).await.unwrap_err();
    assert_eq!(err.code(), "data.insufficient");
    assert_eq!(err.status().as_u16(), 409);

    // A later sync fills the gap → the drop is resolved and the chain works.
    let mut events = two_events();
    events.push(AdjEvent {
        trade_date: d(2024, 6, 1),
        ex_factor: 1.02,
    });
    let full = AdjChain::build(CODE_DROPPED, events).unwrap();
    let upserts: Vec<AdjFactorUpsert> = full.upserts();
    repositories::adj_factor::replace_events(&pool, CODE_DROPPED, "tickflow", &upserts)
        .await
        .unwrap();

    assert_eq!(
        repositories::adj_factor::dropped_total(&pool, CODE_DROPPED)
            .await
            .unwrap(),
        0,
        "a resolved drop must not count any more"
    );
    let chain_now = price::load_chain(&pool, CODE_DROPPED).await.unwrap();
    assert!((chain_now.factor_at(d(2024, 6, 1)) - 1.05 * 1.10 * 1.02).abs() < 1e-9);

    clean(&pool, CODE_DROPPED).await;
}

#[tokio::test]
#[ignore = "requires live Postgres (set DATABASE_URL and run with --ignored)"]
async fn the_dataset_revision_bumps_monotonically() {
    let pool = pool().await;
    ensure_schema(&pool).await;

    let before =
        repositories::dataset_revision::get(&pool, repositories::dataset_revision::ADJ_FACTOR)
            .await
            .unwrap();
    let bumped = repositories::dataset_revision::bump(
        &pool,
        repositories::dataset_revision::ADJ_FACTOR,
        "adj_factor_e2e",
    )
    .await
    .unwrap();
    assert_eq!(bumped, before + 1);
    assert_eq!(
        repositories::dataset_revision::get(&pool, repositories::dataset_revision::ADJ_FACTOR)
            .await
            .unwrap(),
        bumped
    );

    // The snapshot is the fingerprint a cache key is built from.
    let snapshot = repositories::dataset_revision::snapshot(&pool)
        .await
        .unwrap();
    assert_eq!(
        snapshot.get(repositories::dataset_revision::ADJ_FACTOR),
        Some(&bumped)
    );
}
