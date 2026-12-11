//! Integration tests for the M6 factor inspection path — the `factor_reports`
//! and `factor_report_tasks` tables and the report/task lifecycle.
//!
//! Run against a live Postgres:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stock_pilot \
//! cargo test --test factor_reports_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - a report lands with its limitations (`nw_lag: 1` / `horizon` / `executable_short`)
//!   - the report history is per-user (another user sees nothing)
//!   - the task lifecycle goes `queued → running → success`
//!   - a failed task keeps the error code (the frontend branches on `code`)

use chrono::NaiveDate;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use stock_pilot::services::factor::task;
use stock_pilot::services::factor::validate::{
    CostModel, FactorReport, GroupWeighting, IcStats, LongShort, Rebalance, Significance, Verdict,
};

async fn pool() -> sqlx::PgPool {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to Postgres")
}

/// The two tables the factor inspection path owns (mirrors `init_db.sql`).
async fn ensure_schema(pool: &sqlx::PgPool) {
    for stmt in [
        "CREATE TABLE IF NOT EXISTS users (
            id    uuid PRIMARY KEY,
            email varchar(255) NOT NULL UNIQUE,
            password_hash text NOT NULL DEFAULT '',
            created_at timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS factor_reports (
            id             uuid PRIMARY KEY DEFAULT uuid_generate_v4(),
            user_id        uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            factor_id      varchar(48) NOT NULL,
            factor_version int NOT NULL DEFAULT 1,
            asset_type     varchar(8) NOT NULL DEFAULT 'stock',
            start_date     date NOT NULL,
            end_date       date NOT NULL,
            horizon        int NOT NULL DEFAULT 1,
            rebalance      varchar(8) NOT NULL DEFAULT 'daily',
            n_groups       smallint NOT NULL DEFAULT 5,
            weighting      varchar(8) NOT NULL DEFAULT 'equal',
            payload        jsonb NOT NULL,
            fingerprint    varchar(64) NOT NULL,
            limitations    text[] NOT NULL DEFAULT '{}',
            created_at     timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS factor_report_tasks (
            id          uuid PRIMARY KEY DEFAULT uuid_generate_v4(),
            user_id     uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            kind        varchar(32) NOT NULL DEFAULT 'factor_report',
            status      varchar(16) NOT NULL DEFAULT 'queued',
            progress    int NOT NULL DEFAULT 0,
            request     jsonb NOT NULL DEFAULT '{}'::jsonb,
            result      jsonb,
            error_code  varchar(48),
            error       text,
            created_at  timestamptz NOT NULL DEFAULT now(),
            started_at  timestamptz,
            finished_at timestamptz
        )",
    ] {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .expect("ensure schema");
    }
}

/// A throw-away user (the table is `ON DELETE CASCADE` — cleanup is free).
async fn make_user(pool: &sqlx::PgPool) -> Uuid {
    let id = Uuid::new_v4();
    // ★ users.password_hash 是 NOT NULL —— 插一行没有口令的用户会被数据库
    //   拒掉（23502），报出来的是「建不出来」，跟因子平台没关系。
    let hash = bcrypt::hash("TestPass1", 4).expect("hash the fixture password");
    sqlx::query("INSERT INTO users (id, email, password_hash) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(format!("{id}@example.test"))
        .bind(hash)
        .execute(pool)
        .await
        .expect("insert user");
    id
}

fn sample_report(factor_id: &str) -> FactorReport {
    FactorReport {
        factor_id: factor_id.to_string(),
        factor_version: 1,
        asset_type: "stock".to_string(),
        start: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
        end: NaiveDate::from_ymd_opt(2024, 6, 30).unwrap(),
        horizon: 3,
        rebalance: Rebalance::Monthly,
        n_groups: 5,
        weighting: GroupWeighting::Equal,
        ic: IcStats {
            mean: Some(0.031),
            std: Some(0.11),
            ir: Some(0.28),
            win_rate: Some(0.61),
            n_days: 120,
            dropped_days: 3,
            series: Vec::new(),
        },
        groups: Vec::new(),
        long_short: Some(LongShort {
            returns: vec![0.01],
            nav: vec![1.01],
            portfolio_type: "theoretical_factor_spread".to_string(),
            executable_short: false,
            total_return: 0.01,
            annual_return: 0.02,
            max_drawdown: -0.03,
            sharpe: 0.8,
            win_rate: 0.6,
        }),
        turnover: Some(0.12),
        significance: Significance {
            t_nw: Some(2.4),
            t_naive: Some(2.1),
            p_value: Some(0.016),
            q_value: None,
            nw_lag: 1,
        },
        verdict: Verdict::Effective,
        cost: CostModel::default().into(),
        limitations: vec![
            "nw_lag: 1 (horizon > 1 时 lag=1 低估标准误 -> t 值偏乐观)".to_string(),
            "horizon: 3 (前向收益天数)".to_string(),
            "executable_short: false (A 股个人不可融券做空, 多空为理论组合)".to_string(),
        ],
        ic_neutralized: None,
    }
}

/// A report lands with its payload, its fingerprint and its limitations.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn a_report_lands_with_its_limitations() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    let report = sample_report("ma_bias20");
    let id = stock_pilot::repositories::factor::insert_report(&pool, user, &report, "fp-1")
        .await
        .expect("insert report");

    let rows = stock_pilot::repositories::factor::list_reports(&pool, user, "ma_bias20", 10)
        .await
        .expect("list reports");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].factor_id, "ma_bias20");
    assert_eq!(rows[0].horizon, 3);
    assert_eq!(rows[0].rebalance, "monthly");
    assert_eq!(rows[0].fingerprint, "fp-1");

    // The caliber caveats must land in `limitations` (plan §6.6).
    assert!(rows[0].limitations.iter().any(|l| l.contains("nw_lag: 1")));
    assert!(rows[0].limitations.iter().any(|l| l.contains("horizon: 3")));
    assert!(rows[0]
        .limitations
        .iter()
        .any(|l| l.contains("executable_short")));

    // The payload keeps the whole report (including the reserved `ic_neutralized` slot).
    let payload = &rows[0].payload;
    assert_eq!(payload["factor_id"], "ma_bias20");
    assert!(payload["ic_neutralized"].is_null());
    assert_eq!(payload["long_short"]["executable_short"], false);
}

/// The report history is **per user** — another user must not see it.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn the_report_history_is_scoped_to_its_owner() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let owner = make_user(&pool).await;
    let other = make_user(&pool).await;

    stock_pilot::repositories::factor::insert_report(
        &pool,
        owner,
        &sample_report("ma_bias20"),
        "fp-1",
    )
    .await
    .expect("insert report");

    let mine = stock_pilot::repositories::factor::list_reports(&pool, owner, "ma_bias20", 10)
        .await
        .expect("list reports");
    assert_eq!(mine.len(), 1);

    let theirs = stock_pilot::repositories::factor::list_reports(&pool, other, "ma_bias20", 10)
        .await
        .expect("list reports");
    assert!(
        theirs.is_empty(),
        "another user's report must not be visible"
    );

    // `latest_report` filters by owner too.
    let latest = stock_pilot::repositories::factor::latest_report(&pool, other, "ma_bias20")
        .await
        .expect("latest report");
    assert!(latest.is_none());
}

/// The task lifecycle goes `queued → running → success` and keeps the result.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn the_task_lifecycle_reaches_success() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    let request = serde_json::json!({"factor_id": "ma_bias20", "horizon": 1});
    let task_id = task::create(&pool, user, task::TaskKind::FactorReport, &request)
        .await
        .expect("create task");

    let row = task::get(&pool, user, task_id)
        .await
        .expect("get task")
        .expect("task exists");
    assert_eq!(row.status, "queued");
    assert_eq!(row.progress, 0);
    assert_eq!(row.kind, "factor_report");

    task::mark_running(&pool, task_id)
        .await
        .expect("mark running");
    let row = task::get(&pool, user, task_id)
        .await
        .expect("get task")
        .expect("task exists");
    assert_eq!(row.status, "running");
    assert!(row.started_at.is_some());

    let payload = serde_json::json!({"reports": [], "q_values": {}});
    task::mark_success(&pool, task_id, &payload)
        .await
        .expect("mark success");
    let row = task::get(&pool, user, task_id)
        .await
        .expect("get task")
        .expect("task exists");
    assert_eq!(row.status, "success");
    assert_eq!(row.progress, 100);
    assert!(row.finished_at.is_some());
    let stored = row.result.expect("result");
    assert_eq!(stored["reports"], serde_json::json!([]));
}

/// A failed task keeps the error code — the frontend branches on `code`.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn a_failed_task_keeps_its_error_code() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    let task_id = task::create(
        &pool,
        user,
        task::TaskKind::FactorBatchReport,
        &serde_json::json!({}),
    )
    .await
    .expect("create task");
    task::mark_running(&pool, task_id)
        .await
        .expect("mark running");
    task::mark_failed(&pool, task_id, "validation.too_large", "批量检验超限")
        .await
        .expect("mark failed");

    let row = task::get(&pool, user, task_id)
        .await
        .expect("get task")
        .expect("task exists");
    assert_eq!(row.status, "failed");
    assert_eq!(row.error_code.as_deref(), Some("validation.too_large"));
    assert_eq!(row.error.as_deref(), Some("批量检验超限"));

    // Another user cannot read the task.
    let other = make_user(&pool).await;
    assert!(task::get(&pool, other, task_id)
        .await
        .expect("get task")
        .is_none());
}
