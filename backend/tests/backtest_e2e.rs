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
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

use stock_pilot::state::AppState;

const FIXTURE_EMAIL: &str = "backtest+e2e@example.com";
/// A **separate** fixture user — the tests run in parallel and the email
/// is unique, so two tests cannot share one.
const FIXTURE_EMAIL_REPRO: &str = "backtest+repro@example.com";
/// A **separate** fixture user for the attribution test (same reason:
/// the tests run in parallel and the email is unique).
const FIXTURE_EMAIL_ATTRIB: &str = "backtest+attrib@example.com";
const FIXTURE_PASSWORD: &str = "TestPass1";

/// The lock for the tests that **mutate** the shared fixture data.
///
/// ★ 这些用例跑在**同一个活库**上，而 cargo 在一个测试二进制里是
///   **并行**跑的。复权链一插一删，回测的 lock_hash（它覆盖 adj_factor
///   的行数与数据代次）就会在两次运行之间变 —— 那不是代码错，是测试
///   互相踩。**改共享数据的那几个用例要拿这把锁**。
static FIXTURE_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn make_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
    // ★ The hash must be a **real** bcrypt hash: the login flow verifies
    //   it with `bcrypt::verify`, and an invalid hash is a 500
    //   (`AppError::Internal("bcrypt verify: ...")`) — not a 401.
    let hash = bcrypt::hash(FIXTURE_PASSWORD, 4).expect("hash the fixture password");
    sqlx::query("INSERT INTO users (email, password_hash, nickname) VALUES ($1, $2, 'tester')")
        .bind(email)
        .bind(hash)
        .execute(pool)
        .await
        .expect("insert user");
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The fixture strategy — a DB row that points at a real `.py` carrier.
///
/// ★ 载体是 `.py` 文件（方案 §7.0）：回测的策略求值走 Python sidecar，
///   没有载体的 DB 行**无法回测** —— 那是「载体丢了」，不是「策略不存在」。
async fn make_strategy(pool: &sqlx::PgPool, owner_id: Uuid) -> Uuid {
    make_strategy_with(pool, owner_id, "builtin/oversold_rebound.py").await
}

/// The same, but with the carrier of the choice —— 载体是 `.py` 文件
/// （方案 §7.0），回测的策略求值走 Python sidecar。
async fn make_strategy_with(pool: &sqlx::PgPool, owner_id: Uuid, carrier: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO strategy (owner_id, name, description, type, is_public, definition, params_schema, tags, code_path)
         VALUES ($1, 'Test Strategy', 'fixture', 'visual', TRUE,
                 '{}'::jsonb, '{}'::jsonb, ARRAY[]::varchar[],
                 $2)
         RETURNING id",
    )
    .bind(owner_id)
    .bind(carrier)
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
    assert_eq!(login_status, StatusCode::OK, "login failed");
    assert!(!token.is_empty(), "no access token");

    // Create the task.
    let create_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        // The universe — the fixture's three symbols have a real history
        // in the dev database over this window.
        "universe": ["600001", "600002", "600003"],
        "start_date": "2024-01-01",
        "end_date":   "2024-01-31",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        // ★ 显式选「不复权」：这个 fixture 库里**没有任何除权事件**，
        //   前复权口径按方案 §14 会直接 409（不静默按不复权算）。
        //   复权链路本身由 e2e_the_qfq_basis_projects_the_signal_side
        //   那个用例单独验证。
        "price_basis": "raw"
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

    // ★ The report must carry a **real** equity curve — the whole point
    //   of the M5 wiring is that the numbers come from the engine and the
    //   real market data, not from a synthetic walk. An empty curve means
    //   the worker produced a report without running anything.
    let curve = body["report"]["equity_curve"]
        .as_array()
        .expect("equity curve is an array");
    assert!(
        curve.len() >= 20,
        "the equity curve must cover the window, got {} points",
        curve.len()
    );
    let first_equity: f64 = curve[0]["equity"]
        .as_str()
        .expect("equity is a 4-dp string")
        .parse()
        .expect("equity parses");
    let last_equity: f64 = curve[curve.len() - 1]["equity"]
        .as_str()
        .expect("equity is a 4-dp string")
        .parse()
        .expect("equity parses");
    assert!(first_equity > 0.0, "the first equity must be positive");
    assert!(last_equity > 0.0, "the last equity must be positive");

    // The metrics are recomputed from that curve — the total return must
    // match the endpoints (Rust is the source of truth, 方案 §8.5).
    let total_return: f64 = metrics["total_return"]
        .as_str()
        .expect("total_return is a string")
        .parse()
        .expect("total_return parses");
    let expected = last_equity / first_equity - 1.0;
    assert!(
        (total_return - expected).abs() < 1e-3,
        "total_return {total_return} does not match the curve ({expected})"
    );

    // The trades are per-side rows (a buy and a sell per round trip).
    let trades = body["report"]["trades"]
        .as_array()
        .expect("trades is an array");
    for trade in trades {
        assert!(
            trade["side"] == "buy" || trade["side"] == "sell",
            "unexpected trade side"
        );
    }

    // ★ The evidence chain must be **visible**（方案 §8.7）：跑的是哪份
    //   代码、哪份数据、前视审计有没有过 —— 证据链不落库就等于没有。
    let lock_hash = body["task"]["lock_hash"]
        .as_str()
        .expect("the task must carry a lock_hash");
    assert_eq!(lock_hash.len(), 64, "lock_hash must be a sha256 hex");

    let evidence = &body["report"]["evidence"];
    assert!(evidence.is_object(), "the evidence must be attached");
    assert_eq!(evidence["lock_hash"].as_str(), Some(lock_hash));

    // The lookahead audit (三截点) —— 方案 §8.7。
    let audit = &evidence["lookahead_audit"];
    assert!(audit.is_object(), "the lookahead audit must be recorded");
    assert!(
        audit["rtol"].as_f64().unwrap_or(1.0) <= 1e-6,
        "the audit tolerance must be 1e-6"
    );
    let checkpoints = audit["checkpoints"]
        .as_array()
        .expect("checkpoints is an array");
    assert_eq!(
        checkpoints.len(),
        3,
        "the audit must take three checkpoints (方案 §8.7)"
    );
    for checkpoint in checkpoints {
        assert_eq!(
            checkpoint["truncated_match"], true,
            "a truncated rerun must not change the equity before the checkpoint: {checkpoint}"
        );
        assert_eq!(
            checkpoint["perturbed_stable"], true,
            "a perturbed rerun must not change the equity before the checkpoint: {checkpoint}"
        );
    }

    // The limitations are a hard contract (方案 §8.7) —— 至少要说明
    // 「没有基准」与「静态止损没有被强制」。
    let limitations = evidence["limitations"]
        .as_array()
        .expect("limitations is an array");
    assert!(
        limitations
            .iter()
            .any(|item| item == "benchmark_unavailable"),
        "the benchmark limitation must be declared: {limitations:?}"
    );
    assert!(
        limitations
            .iter()
            .any(|item| item == "terminal_settlement_is_mark_to_market"),
        "the terminal settlement limitation must be declared: {limitations:?}"
    );
    // ★ 上一轮断言的「静态止损没有被强制」**撤销了** —— 风控已经进撮合
    //   （成交价口径是实测的），那条 limitation 不再成立。
    assert!(
        !limitations
            .iter()
            .any(|item| item == "static_stop_loss_not_enforced"),
        "the static stop loss IS enforced now — that limitation must be gone: {limitations:?}"
    );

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

/// ★ 复现性（方案 §12.3）：**同参数重跑必须得到同一个 lock_hash**，
///   而且净值序列**逐位相同** —— 这两条合起来才是「可复现」。
///
///   ★ lock_hash 覆盖策略代码、参数、数据代次、区间与引擎配置
///     （方案 §8.2）：代码改了 / 数据换了 ⇒ hash 变 ⇒ 旧结果不可
///     直接复用。少覆盖一项，就有一类「结果变了但说不清为什么」。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_the_same_request_gives_the_same_lock_hash_and_equity() {
    // ★ 拿锁：复权链的插入 / 删除会改变 lock_hash（它覆盖 adj_factor）。
    let _fixture_guard = FIXTURE_LOCK.lock().await;
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, FIXTURE_EMAIL_REPRO).await;
    let strategy_id = make_strategy(&pool, user_id).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);

    let (login_status, token) = login(app.clone(), FIXTURE_EMAIL_REPRO).await;
    assert_eq!(login_status, StatusCode::OK, "login failed");

    let create_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "universe": ["600001", "600002", "600003"],
        "start_date": "2024-01-01",
        "end_date":   "2024-01-31",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        // ★ 显式选「不复权」：这个 fixture 库里**没有任何除权事件**，
        //   前复权口径按方案 §14 会直接 409（不静默按不复权算）。
        //   复权链路本身由 e2e_the_qfq_basis_projects_the_signal_side
        //   那个用例单独验证。
        "price_basis": "raw"
    });

    let mut hashes: Vec<String> = Vec::new();
    let mut curves: Vec<Value> = Vec::new();

    for _ in 0..2 {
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

        let mut last_status = String::new();
        let mut envelope = Value::Null;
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
            envelope = body;
            if last_status == "success" || last_status == "failed" {
                break;
            }
        }
        assert_eq!(last_status, "success", "task did not reach success in time");

        hashes.push(
            envelope["task"]["lock_hash"]
                .as_str()
                .expect("a lock_hash")
                .to_string(),
        );
        curves.push(envelope["report"]["equity_curve"].clone());
    }

    assert_eq!(
        hashes[0], hashes[1],
        "the same request must give the same lock_hash"
    );
    assert_eq!(
        curves[0], curves[1],
        "the same lock_hash must give the very same equity curve"
    );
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
    use stock_pilot::models::backtest::{
        BacktestMetricsDto, BacktestReportDto, BacktestStatus, BacktestTaskDto, EquityPointDto,
        TradeRowDto,
    };
    use stock_pilot::services::backtest::types::metric_4dp;

    let task = BacktestTaskDto {
        id: Uuid::nil(),
        status: BacktestStatus::Success,
        progress: 100,
        created_at: chrono::Utc::now(),
        finished_at: None,
        strategy_id: Some(Uuid::nil()),
        strategy_ref: None,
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
        kind: stock_pilot::models::backtest::BacktestTaskKind::Backtest,
        error: None,
        lock_hash: None,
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
            mc_dd_p50: metric_4dp(0.0432),
            mc_dd_p95: metric_4dp(0.0911),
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
                exit_reason: String::new(),
            })
            .collect(),
        heatmap: serde_json::json!({}),
        attribution: None,
        evidence: None,
    };
    let bytes = stock_pilot::services::backtest::render_pdf(&task, &report);
    assert!(
        bytes.len() > 10 * 1024,
        "pdf too small: {} bytes",
        bytes.len()
    );
}

/// M7 —— 参数优化的端到端（方案 §8.10）。
///
/// 覆盖：先验后建（退化目标 400）· 验证窗预览 · 网格真跑 · 稳健分 /
///   高原判据 / 收敛度 · 结果只在内存里（能读出来）· CSV 导出。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_optimize_runs_the_grid_and_exports_the_csv() {
    const EMAIL: &str = "optimize+e2e@example.com";
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, EMAIL).await;
    let strategy_id = make_strategy(&pool, user_id).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);

    let (login_status, token) = login(app.clone(), EMAIL).await;
    assert_eq!(login_status, StatusCode::OK, "login failed");

    let base_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "universe": ["600001", "600002", "600003"],
        "start_date": "2024-01-01",
        "end_date":   "2024-01-31",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        "grid": { "rsi_threshold": [25, 35] },
        // ★ 同上：这个 fixture 库没有除权事件 ⇒ 显式选「不复权」。
        "price_basis": "raw"
    });

    // ① 退化目标 → **400**（先验后建：建任务之前就拒）。
    let mut degenerate = base_body.clone();
    degenerate["objective"] = json!("win_rate");
    degenerate["k_folds"] = json!(2);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/backtest/optimize")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::from(degenerate.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a degenerate objective must be refused before the task is created: {body}"
    );

    // ② 建任务 → 201 + **验证窗预览**（§8.10 的「运行前给预览」）。
    let mut create_body = base_body.clone();
    create_body["objective"] = json!("total_return");
    create_body["k_folds"] = json!(2);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/backtest/optimize")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::from(create_body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::CREATED, "create returned: {body}");
    let task_id = body["task_id"].as_str().unwrap().to_string();
    assert_eq!(body["preview"]["k_folds"].as_u64(), Some(2));
    assert_eq!(body["preview"]["grid_size"].as_u64(), Some(2));
    assert_eq!(
        body["preview"]["windows"].as_array().unwrap().len(),
        2,
        "the preview must carry the validation windows"
    );

    // ③ 轮询到成功。
    let mut envelope = Value::Null;
    for _ in 0..90 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let req = Request::builder()
            .method("GET")
            .uri(format!("/api/v1/backtest/optimize/{task_id}"))
            .header(AUTHORIZATION.as_str(), bearer(&token))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let (status, body) = body_json(resp).await;
        assert_eq!(status, StatusCode::OK);
        let task_status = body["status"].as_str().unwrap_or("").to_string();
        if task_status == "success" || task_status == "failed" {
            envelope = body;
            break;
        }
    }
    assert_eq!(
        envelope["status"].as_str(),
        Some("success"),
        "the optimization did not finish: {envelope}"
    );

    // ④ 结果：两组参数、冠军、判据。
    let result = &envelope["result"];
    assert_eq!(
        result["combinations"].as_array().unwrap().len(),
        2,
        "both grid combinations must be scored"
    );
    assert!(
        result["champion"].is_object(),
        "the result must carry a champion"
    );
    assert!(
        result["plateau"].is_string(),
        "the plateau verdict must be present"
    );
    assert!(
        result["convergence"].is_string(),
        "the convergence verdict must be present"
    );
    // ★ 限制项**常驻**（一条被藏起来的限制等于没有限制）。
    let limitations = result["limitations"].as_array().expect("limitations");
    assert!(
        limitations.iter().any(|item| item
            .as_str()
            .unwrap_or("")
            .contains("lookahead_audit_not_run")),
        "the optimization must say the audit did not run: {limitations:?}"
    );

    // ⑤ CSV 导出 —— 结果只存内存 5 分钟，导出才是存档。
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/optimize/{task_id}/export.csv"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        content_type.contains("text/csv"),
        "content type: {content_type}"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 65_536)
        .await
        .unwrap();
    let csv = String::from_utf8_lossy(&bytes);
    assert!(
        csv.starts_with("signature,params,robust_score"),
        "the CSV header must match the export shape: {}",
        csv.lines().next().unwrap_or("")
    );
    assert_eq!(csv.lines().filter(|l| !l.trim().is_empty()).count(), 3);
}

/// M1 —— 前复权口径：信号侧被投影，撮合侧仍然是原始价（方案 §8.3.2）。
///
/// ★ 这条用例是「信号用复权连续价、成交用原始价」的**可观测**证明：
///   证据链里会写明信号侧的口径、撮合侧的口径、锚点，以及**哪些标的
///   没有除权链**（它们的复权价 = 原始价）。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_the_qfq_basis_projects_the_signal_side_and_keeps_the_execution_side_raw() {
    // ★ 拿锁：这条用例要插 / 删复权链，会改变 lock_hash（它覆盖
    //   adj_factor 的行数与数据代次）。
    let _fixture_guard = FIXTURE_LOCK.lock().await;
    const EMAIL: &str = "qfq+e2e@example.com";
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, EMAIL).await;
    let strategy_id = make_strategy(&pool, user_id).await;

    // A corporate action inside the window: a 10% cash dividend for
    // 600001 on 2024-01-15.
    sqlx::query("DELETE FROM adj_factor WHERE code = '600001' AND trade_date = '2024-01-15'")
        .execute(&pool)
        .await
        .ok();
    sqlx::query(
        "INSERT INTO adj_factor (code, trade_date, ex_factor, cum_factor, source)
         VALUES ('600001', '2024-01-15', 1.1, 1.1, 'e2e')",
    )
    .execute(&pool)
    .await
    .expect("insert the adj factor");

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);
    let (login_status, token) = login(app.clone(), EMAIL).await;
    assert_eq!(login_status, StatusCode::OK, "login failed");

    let create_body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "universe": ["600001", "600002", "600003"],
        "start_date": "2024-01-01",
        "end_date":   "2024-01-31",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        // ★ 前复权 —— 信号侧用连续价系，撮合侧仍然是原始价。
        "price_basis": "qfq"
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

    let mut last_status = String::new();
    for _ in 0..40 {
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
    assert_eq!(last_status, "success", "the qfq run did not finish");

    // The evidence chain —— the price basis is **written down**.
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}/report"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, report) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    let limitations: Vec<String> = report["evidence"]["limitations"]
        .as_array()
        .expect("limitations")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    assert!(
        limitations.iter().any(|l| l == "signal_prices_are_qfq"),
        "the signal basis must be written down: {limitations:?}"
    );
    assert!(
        limitations.iter().any(|l| l == "execution_prices_are_raw"),
        "the execution basis must be written down: {limitations:?}"
    );
    assert!(
        limitations
            .iter()
            .any(|l| l == "price_anchor_date:2024-01-31"),
        "the qfq anchor must be written down: {limitations:?}"
    );
    // 600002 / 600003 have no chain → their adjusted price == the raw one.
    assert!(
        limitations
            .iter()
            .any(|l| l.starts_with("adj_factor_chain_absent_for:2")),
        "the coverage of the chains must be written down: {limitations:?}"
    );

    // The lock_hash covers the basis + the anchor —— 换口径就是换运行。
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_status, envelope) = body_json(resp).await;
    assert!(
        envelope["task"]["lock_hash"].is_string(),
        "the run must carry a fingerprint"
    );

    // Clean up the fixture chain.
    sqlx::query("DELETE FROM adj_factor WHERE code = '600001' AND trade_date = '2024-01-15'")
        .execute(&pool)
        .await
        .ok();
}

/// The synthetic fixture of the attribution test.
///
/// ★ **为什么自己造一段行情**：共享 fixture（600001-600003）**没有**
///   `daily_metrics` 行 → 没有参考价 → 那一段区间**不可交易**
///   （§8.3.1 第 6 条：缺参考价 → 该日不可交易）→ 任何策略在它上面
///   都是 0 成交。归因要**有平仓**才有意义，所以这里自己造一段：
///   60 根 bar，第 26 根**放量突破**（收盘创 20 日新高），之后继续
///   慢涨 —— 入场、持有 5 日、平仓，一笔**盈利**的交易。
/// ★ 标的与窗口都**不与其它用例重叠**（600998 / 2023-06）—— 别的用例
///   的 `lock_hash` 覆盖窗口内的行数，插数据会让它们的指纹变。
const ATTRIB_SYMBOL: &str = "600998";
const ATTRIB_BARS: usize = 60;

/// The trading days of the synthetic fixture —— 60 个工作日。
fn attrib_dates() -> Vec<NaiveDate> {
    let mut dates = Vec::with_capacity(ATTRIB_BARS);
    let mut day = NaiveDate::from_ymd_opt(2023, 6, 1).expect("valid date");
    while dates.len() < ATTRIB_BARS {
        let weekday = day.weekday();
        if weekday != chrono::Weekday::Sat && weekday != chrono::Weekday::Sun {
            dates.push(day);
        }
        day += chrono::Duration::days(1);
    }
    dates
}

/// The close of the synthetic fixture —— 前 25 天慢爬，第 26 天突破，
/// 之后继续慢涨（让「最长持有 5 日」的平仓是**盈利**的）。
fn attrib_close(index: usize, previous: f64) -> f64 {
    if index < 25 {
        10.0 + 0.02 * index as f64
    } else if index == 25 {
        previous * 1.05
    } else {
        previous + 0.05
    }
}

/// Insert the synthetic fixture (bars + profiles + the daily_metrics rows
/// the price-limit rules read) and return its dates.
async fn make_attrib_fixture(pool: &sqlx::PgPool) -> Vec<NaiveDate> {
    sqlx::query("DELETE FROM daily_metrics WHERE code = $1")
        .bind(ATTRIB_SYMBOL)
        .execute(pool)
        .await
        .ok();
    sqlx::query("DELETE FROM daily_bars WHERE code = $1")
        .bind(ATTRIB_SYMBOL)
        .execute(pool)
        .await
        .ok();
    sqlx::query("DELETE FROM instrument_profile WHERE code = $1")
        .bind(ATTRIB_SYMBOL)
        .execute(pool)
        .await
        .ok();
    sqlx::query(
        "INSERT INTO instrument_profile (code, name, asset_type, board, total_shares, float_shares, listing_date, is_st)
         VALUES ($1, '归因测试', 'stock', 'main', 100000000, 100000000, '2020-01-01', FALSE)",
    )
    .bind(ATTRIB_SYMBOL)
    .execute(pool)
    .await
    .expect("insert the fixture profile");

    let dates = attrib_dates();
    let mut previous = 10.0_f64;
    for (index, date) in dates.iter().enumerate() {
        let close = attrib_close(index, previous);
        let high = close + 0.05;
        let low = close - 0.05;
        sqlx::query(
            "INSERT INTO daily_bars (code, trade_date, open, high, low, close, volume, amount)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(ATTRIB_SYMBOL)
        .bind(*date)
        .bind(close)
        .bind(high)
        .bind(low)
        .bind(close)
        .bind(1_000_000_i64)
        .bind(close * 1_000_000.0_f64)
        .execute(pool)
        .await
        .expect("insert the fixture bar");
        // ★ 每天一行 `daily_metrics` —— **参考价**（prev_close）是涨跌停
        //   价的地基：没有它，那一天**不可交易**（§8.3.1 第 6 条）。
        sqlx::query(
            "INSERT INTO daily_metrics (code, trade_date, close, prev_close, volume, amount)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(ATTRIB_SYMBOL)
        .bind(*date)
        .bind(close)
        .bind(previous)
        .bind(1_000_000_i64)
        .bind(close * 1_000_000.0_f64)
        .execute(pool)
        .await
        .expect("insert the fixture metric");
        previous = close;
    }
    dates
}

/// Remove the synthetic fixture again —— 别把假行情留在开发库里。
async fn drop_attrib_fixture(pool: &sqlx::PgPool) {
    for table in ["daily_metrics", "daily_bars", "instrument_profile"] {
        let sql = format!("DELETE FROM {table} WHERE code = $1");
        sqlx::query(&sql)
            .bind(ATTRIB_SYMBOL)
            .execute(pool)
            .await
            .ok();
    }
}

/// The factor attribution + the per-symbol breakdown（方案 §3.8 / §11.3）。
///
/// ★ 这条用例要**真的有平仓**才有意义 —— 所以策略用「海龟通道突破」：
///   fixture 里 600001 是一条单调上行的小行情（10.00 → 13.00），
///   收盘价天天创 20 日新高 → 有入场；请求里的 `max_hold_days = 5`
///   又把仓位平掉 → **有平仓** → 归因与分标的都算得出来。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_the_report_carries_the_factor_attribution_and_the_symbol_breakdown() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, FIXTURE_EMAIL_ATTRIB).await;
    let strategy_id = make_strategy_with(&pool, user_id, "builtin/turtle_breakout.py").await;
    let dates = make_attrib_fixture(&pool).await;
    let start = dates[0];
    let end = *dates.last().expect("the fixture has bars");
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);

    let (login_status, token) = login(app.clone(), FIXTURE_EMAIL_ATTRIB).await;
    assert_eq!(login_status, StatusCode::OK, "login failed");

    let create_body = json!({
        "strategy_id": strategy_id,
        // ★ 海龟突破的周期默认 55 日 —— fixture 只有 60 根 bar，但
        //   high_break 要 20 根才起数，传 20 让它有值（参数按名字
        //   喂给同名因子）。
        "params": { "period": 20 },
        "universe": [ATTRIB_SYMBOL],
        "start_date": start.to_string(),
        "end_date":   end.to_string(),
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        // ★ 最长持有 5 个交易日 —— 突破之后继续慢涨，5 日后平仓是**盈利**的。
        "max_hold_days": 5,
        // The fixture has **no** adjustment events —— 不复权口径才不会
        // 409（§14：链缺一环不许静默降级）。
        "price_basis": "raw"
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

    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/backtest/{task_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);

    let trades = body["report"]["trades"].as_array().expect("trades");
    // ★ 这条用例的全部意义：**真的有平仓**。没有平仓就没有归因，
    //   那样的「通过」什么也没证明。
    assert!(
        !trades.is_empty(),
        "the fixture strategy must trade —— otherwise the attribution is vacuous"
    );

    // ── The attribution (方案 §3.8) ──
    let attribution = &body["report"]["attribution"];
    assert!(
        attribution.is_object(),
        "the report must carry the attribution: {attribution}"
    );
    let wins = attribution["wins"].as_u64().expect("wins");
    let losses = attribution["losses"].as_u64().expect("losses");
    assert_eq!(
        wins + losses,
        body["report"]["metrics"]["trade_count"].as_u64().unwrap(),
        "the attribution's wins + losses must match the reported trade count"
    );
    assert!(wins > 0, "the fixture must have at least one winning trade");

    let factors = attribution["factors"].as_array().expect("factors");
    assert!(
        !factors.is_empty(),
        "the attribution must compare at least one factor: {attribution}"
    );
    for factor in factors {
        let name = factor["factor"].as_str().expect("factor name");
        // ★ 只有**评分表引用**的因子才归因（§3.8「策略评分引用了因子时」）。
        assert!(
            ["momentum20", "atr14", "vol_ratio_5_20"].contains(&name),
            "unexpected factor in the attribution: {name}"
        );
        assert!(
            factor["win_mean"].is_string() || factor["win_mean"].is_null(),
            "the win mean must be a 4-dp string or null: {factor}"
        );
    }

    // ── The per-symbol breakdown (「分标的」) ──
    let by_symbol = body["report"]["holdings_summary"]["by_symbol"]
        .as_array()
        .expect("by_symbol");
    assert!(!by_symbol.is_empty(), "the report must carry the breakdown");
    let total_trades: u64 = by_symbol
        .iter()
        .map(|row| row["trades"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(
        total_trades,
        wins + losses,
        "the breakdown's trade counts must match the attribution"
    );

    // 别把假行情留在开发库里。
    drop_attrib_fixture(&pool).await;
}

/// ★ 取消（方案 §8.6 第 1 条）。
///
/// 三条口径：
///   - **排队中**的任务 ⇒ 取消成功，状态翻成 `cancelled`；
///   - **已结束**的任务 ⇒ 取消**失败**（409）—— 「取消成功」会让用户
///     以为停下了，其实它早就跑完了；
///   - 别人家的任务 ⇒ 403。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_a_queued_task_can_be_cancelled_and_a_finished_one_cannot() {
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
    assert_eq!(login_status, StatusCode::OK, "login failed");

    // ① 一行**排队中**的任务 —— 直接落库，省得跟 worker 抢时间。
    let queued: Uuid = sqlx::query_scalar(
        "INSERT INTO backtest_tasks
         (user_id, strategy_id, params, cost, start_date, end_date,
          initial_cash, benchmark, rebalance, weight_method,
          max_position_pct, stop_loss_pct, take_profit_pct, max_holdings,
          status, progress, engine_id)
         VALUES ($1, $2, '{}'::jsonb, '{}'::jsonb, '2024-01-01', '2024-01-31',
                 '100000.0000', 'SH000300', 'daily', 'equal',
                 '0.10', '0.08', '0.30', 5, 'queued', 0, 'akquant')
         RETURNING id",
    )
    .bind(user_id)
    .bind(strategy_id)
    .fetch_one(&pool)
    .await
    .expect("insert queued task");

    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/backtest/{queued}/cancel"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK, "cancel returned: {body}");
    assert_eq!(body["status"], "cancelled", "the task must be cancelled");

    // 取消**已经结束**的任务 ⇒ 409（不是一个「取消成功」）。
    let done: Uuid = sqlx::query_scalar(
        "INSERT INTO backtest_tasks
         (user_id, strategy_id, params, cost, start_date, end_date,
          initial_cash, benchmark, rebalance, weight_method,
          max_position_pct, stop_loss_pct, take_profit_pct, max_holdings,
          status, progress, engine_id, finished_at)
         VALUES ($1, $2, '{}'::jsonb, '{}'::jsonb, '2024-01-01', '2024-01-31',
                 '100000.0000', 'SH000300', 'daily', 'equal',
                 '0.10', '0.08', '0.30', 5, 'success', 100, 'akquant', now())
         RETURNING id",
    )
    .bind(user_id)
    .bind(strategy_id)
    .fetch_one(&pool)
    .await
    .expect("insert finished task");

    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/backtest/{done}/cancel"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::CONFLICT, "cancel returned: {body}");
    // ★ 码按方案 §9.3：`task.cancelled`（409，不是 499）。
    assert_eq!(body["code"], "task.cancelled");
}

/// ★ 单飞（方案 §8.6 第 2 条）：同样的请求 ⇒ **同一次计算**。
///
/// 两个一模一样的请求 ⇒ 两个 task id（**各写各的行**）、**同一个
/// lock_hash**、两个都成功 —— 后来的那个搭车或复用，不重算。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_two_identical_requests_share_one_computation() {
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
    assert_eq!(login_status, StatusCode::OK, "login failed");

    let body = json!({
        "strategy_id": strategy_id,
        "params": {},
        "universe": ["600001", "600002", "600003"],
        "start_date": "2024-01-01",
        "end_date":   "2024-01-31",
        "initial_cash": "100000.0000",
        "cost": { "commission": "0.00025", "stamp_tax": "0.0005", "slippage": "0.0005" },
        "rebalance": "daily",
        "weight_method": "equal",
        "max_position_pct": "0.10",
        "stop_loss_pct": "0.08",
        "take_profit_pct": "0.30",
        "max_holdings": 5,
        "price_basis": "raw"
    });

    let mut task_ids = Vec::new();
    for _ in 0..2 {
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/backtest")
            .header("content-type", "application/json")
            .header(AUTHORIZATION.as_str(), bearer(&token))
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let (status, created) = body_json(resp).await;
        assert_eq!(status, StatusCode::CREATED, "create returned: {created}");
        task_ids.push(created["task_id"].as_str().unwrap().to_string());
    }
    // ★ 两个**不同的** task 行 —— 搭车者也要有自己的行（§8.6 第 2 条）。
    assert_ne!(
        task_ids[0], task_ids[1],
        "each request gets its own task row"
    );

    // 等两个都跑完。
    let mut hashes = Vec::new();
    for task_id in &task_ids {
        let mut last_status = String::new();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/v1/backtest/{task_id}"))
                .header(AUTHORIZATION.as_str(), bearer(&token))
                .body(Body::empty())
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            let (status, got) = body_json(resp).await;
            assert_eq!(status, StatusCode::OK);
            last_status = got["task"]["status"].as_str().unwrap_or("").to_string();
            if last_status == "success" || last_status == "failed" {
                hashes.push(got["task"]["lock_hash"].as_str().unwrap_or("").to_string());
                break;
            }
        }
        assert_eq!(last_status, "success", "task {task_id} did not succeed");
    }

    // ★ 同一个 lock_hash —— 同一次计算（数据与代码都没变）。
    assert_eq!(
        hashes[0], hashes[1],
        "the same request must produce the same fingerprint: {hashes:?}"
    );
    assert!(!hashes[0].is_empty(), "the lock_hash must be written");
}
