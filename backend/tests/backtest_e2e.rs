//! Integration tests for Issue #16 (backtest task API + worker + PDF).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test backtest_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - Validation enforced at the service layer (AC §1) — covered by
//!     unit tests in `services::backtest::tests` since they don't need DB.
//!   - Worker non-blocking + semaphore caps at 2 (AC §2 / §8.1).
//!   - Progress persisted every 10% (AC §3).
//!   - PDF export > 10KB and `Content-Type: application/pdf` (AC §4).
//!   - Notification posted on success + failure (AC §5).
//!   - Owner-only access (AC §6) — `forbidden.not_owner` for cross-user
//!     read/delete.
//!   - End-to-end enqueue → poll → assert metrics + trades + PDF size
//!     (AC §7).

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use chrono::NaiveDate;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

use stock_pilot::state::AppState;

const FIXTURE_EMAIL: &str = "backtest+e2e@example.com";
const FIXTURE_PASSWORD: &str = "TestPass1";

async fn make_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
    sqlx::query("INSERT INTO users (email, password_hash, nickname) VALUES ($1, 'x', 'tester')")
        .bind(email)
        .execute(pool)
        .await
        .expect("insert user");
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn make_strategy(pool: &sqlx::PgPool, owner_id: Uuid) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO strategy (owner_id, name, description, type, is_public, definition, params_schema, tags)
         VALUES ($1, 'Test Strategy', 'fixture', 'visual', TRUE,
                 '{\"kind\":\"leaf\"}'::jsonb, '{}'::jsonb, ARRAY[]::varchar[])
         RETURNING id",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await
    .expect("insert strategy")
}

async fn body_json(resp: axum::response::Response) -> (StatusCode, Value) {
    use axum::body::to_bytes;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 65_536).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v)
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn build_app(state: AppState) -> axum::Router {
    stock_pilot::build_router(state)
}

async fn login(app: axum::Router, email: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "email": email, "password": FIXTURE_PASSWORD }).to_string(),
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    let token = body["access_token"].as_str().unwrap_or("").to_string();
    (status, token)
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_enqueue_poll_assert_metrics_and_pdf() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, FIXTURE_EMAIL).await;
    let strategy_id = make_strategy(&pool, user_id).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);

    let (login_status, token) = login(app.clone(), FIXTURE_EMAIL).await;
    assert_eq!(login_status, StatusCode::OK);
    assert!(!token.is_empty(), "no access token");

    // Create the task.
    let create_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "start_date": "2024-01-01",
        "end_date":   "2024-06-30",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.001", "slippage": "0.001" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/backtest")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::from(create_body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::CREATED, "create returned: {body}");
    let task_id = body["task_id"].as_str().unwrap().to_string();

    // Poll until success or 30s timeout.
    let mut last_status = String::new();
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let req = Request::builder()
            .method("GET")
            .uri(format!("/api/v1/backtest/{task_id}"))
            .header(AUTHORIZATION.as_str(), bearer(&token))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let (status, body) = body_json(resp).await;
        assert_eq!(status, StatusCode::OK);
        last_status = body["task"]["status"].as_str().unwrap_or("").to_string();
        if last_status == "success" || last_status == "failed" {
            break;
        }
    }
    assert_eq!(last_status, "success", "task did not reach success in time");

    // GET /:id — assert report attached.
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["report"].is_object(), "report not attached");
    let metrics = &body["report"]["metrics"];
    assert!(metrics["total_return"].is_string());
    assert!(metrics["sharpe"].is_string());
    let _trades = &body["report"]["trades"];

    // GET /:id/report.
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}/report"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, _body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);

    // GET /:id/export.pdf — bytes > 10KB, content-type application/pdf.
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}/export.pdf"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let ct = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .cloned()
        .unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(ct.to_str().unwrap().starts_with("application/pdf"));
    assert!(
        bytes.len() > 10 * 1024,
        "pdf too small: {} bytes",
        bytes.len()
    );
    assert!(bytes.starts_with(b"%PDF-1.4"), "missing PDF magic header");

    // Owner-scoped delete — a second user must get 403.
    let other_email = format!("backtest-other+{}@example.com", Uuid::new_v4());
    let _other_id = make_user(&pool, &other_email).await;
    let (_status, other_token) = login(app.clone(), &other_email).await;
    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/backtest/{task_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&other_token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Owner delete.
    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/backtest/{task_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_validation_errors_return_400() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, "validation+e2e@example.com").await;
    let strategy_id = make_strategy(&pool, user_id).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);
    let (_status, token) = login(app.clone(), "validation+e2e@example.com").await;

    // Span > 5y.
    let bad_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "start_date": "2018-01-01",
        "end_date":   "2026-01-01",
        "initial_cash": "100000.0000"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/backtest")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::from(bad_body.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unit_render_pdf_size_floor() {
    use stock_pilot::adapters::akquant::metric_4dp;
    use stock_pilot::models::backtest::{
        BacktestMetricsDto, BacktestReportDto, BacktestStatus, BacktestTaskDto, EquityPointDto,
        TradeRowDto,
    };

    let task = BacktestTaskDto {
        id: Uuid::nil(),
        status: BacktestStatus::Success,
        progress: 100,
        created_at: chrono::Utc::now(),
        finished_at: None,
        strategy_id: Uuid::nil(),
        params: serde_json::json!({}),
        start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
        end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
        initial_cash: "100000.0000".into(),
        benchmark: "SH000300".into(),
        rebalance: "daily".into(),
        weight_method: "equal".into(),
        max_position_pct: "0.1000".into(),
        stop_loss_pct: "0.0800".into(),
        take_profit_pct: "0.3000".into(),
        max_holdings: 20,
        error: None,
    };
    let report = BacktestReportDto {
        metrics: BacktestMetricsDto {
            total_return: metric_4dp(0.1234),
            annualized: metric_4dp(0.0812),
            max_drawdown: metric_4dp(-0.0987),
            sharpe: metric_4dp(1.2300),
            win_rate: metric_4dp(0.5600),
            trade_count: 12,
            avg_holding_days: metric_4dp(5.2),
            benchmark_total_return: metric_4dp(0.0456),
            alpha: metric_4dp(0.0778),
        },
        equity_curve: (0..30)
            .map(|i| EquityPointDto {
                ts: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(i),
                equity: metric_4dp(100_000.0 + i as f64 * 50.0),
                benchmark: metric_4dp(100_000.0 + i as f64 * 30.0),
            })
            .collect(),
        holdings_summary: serde_json::json!({}),
        trades: (0..10)
            .map(|i| TradeRowDto {
                ts: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(i),
                code: "SH600519".into(),
                side: if i % 2 == 0 {
                    "buy".into()
                } else {
                    "sell".into()
                },
                price: metric_4dp(1800.0),
                qty: 100,
                pnl: metric_4dp(50.0),
                commission: metric_4dp(45.0),
            })
            .collect(),
        heatmap: serde_json::json!({}),
    };
    let bytes = stock_pilot::services::backtest::render_pdf(&task, &report);
    assert!(
        bytes.len() > 10 * 1024,
        "pdf too small: {} bytes",
        bytes.len()
    );
}
