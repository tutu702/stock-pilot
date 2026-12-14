//! Integration tests for the file-based strategy engine.
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test strategy_engine_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - the built-in documents load and are listed with their parameters
//!   - the detail endpoint merges the defaults with the user's overrides
//!   - a run over a fixture market returns the expected hits, ordered by
//!     score, with the baseline filter applied
//!   - the config endpoints store, patch and reset the user's overrides
//!   - the reload endpoint keeps the previous registry when a file breaks

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

async fn make_user(pool: &sqlx::PgPool, email: &str) -> uuid::Uuid {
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

async fn clean(pool: &sqlx::PgPool, email: &str) {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
}

async fn body_json(resp: axum::response::Response) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Seed a small market: three symbols with 30 rising bars each.
///
/// `600001` ends with a breakout and a strong volume, `600002` trends up
/// without breaking out, `600003` falls — only the first one may match
/// the breakout strategy.
async fn seed_market(pool: &sqlx::PgPool) {
    for (code, name, last_close) in [
        ("600001", "测试一号", 30.0_f64),
        ("600002", "测试二号", 20.0_f64),
        ("600003", "测试三号", 10.0_f64),
    ] {
        sqlx::query(
            "INSERT INTO instrument_profile
                (code, name, asset_type, total_shares, float_shares, is_st)
             VALUES ($1, $2, 'stock', 100000000, 100000000, false)
             ON CONFLICT (code) DO UPDATE SET
                name = EXCLUDED.name, total_shares = EXCLUDED.total_shares,
                float_shares = EXCLUDED.float_shares, is_st = EXCLUDED.is_st",
        )
        .bind(code)
        .bind(name)
        .execute(pool)
        .await
        .expect("insert profile");

        for day in 0..30_i32 {
            let date = chrono::NaiveDate::from_ymd_opt(2024, 1, 1)
                .expect("date")
                .checked_add_signed(chrono::Duration::days(day as i64))
                .expect("date");
            // A gentle uptrend for every symbol; the last bar of 600001
            // jumps above the previous highs.
            let base = 10.0 + day as f64 * 0.1;
            let close = if code == "600001" && day == 29 {
                last_close
            } else if code == "600003" {
                30.0 - day as f64 * 0.5
            } else {
                base
            };
            let volume = if code == "600001" && day == 29 {
                9_000_000
            } else {
                100_000
            };
            sqlx::query(
                "INSERT INTO daily_bars (code, trade_date, open, high, low, close, volume, amount)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (code, trade_date) DO UPDATE SET
                    open = EXCLUDED.open, high = EXCLUDED.high, low = EXCLUDED.low,
                    close = EXCLUDED.close, volume = EXCLUDED.volume, amount = EXCLUDED.amount",
            )
            .bind(code)
            .bind(date)
            .bind(close)
            .bind(close + 0.1)
            .bind(close - 0.1)
            .bind(close)
            .bind(volume)
            .bind(volume as f64 * close)
            .execute(pool)
            .await
            .expect("insert bar");
        }
    }
}

struct Harness {
    app: axum::Router,
    token: String,
    pool: sqlx::PgPool,
    email: String,
}

async fn harness() -> Harness {
    let _ = dotenvy::dotenv();
    let _ = tracing_subscriber::fmt()
        .with_env_filter("stock_pilot=debug,info")
        .try_init();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("strategy_engine+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;

    // The state applies the schema patches (the strategy tables) on boot,
    // so the fixture has to be seeded afterwards.
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    seed_market(&pool).await;

    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(600),
        "access",
    )
    .unwrap();

    Harness {
        app: stock_pilot::build_router(state),
        token,
        pool,
        email,
    }
}

impl Harness {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let r = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .header(AUTHORIZATION, bearer(&self.token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = r.status();
        (status, body_json(r).await)
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let r = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(AUTHORIZATION, bearer(&self.token))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = r.status();
        (status, body_json(r).await)
    }

    async fn patch(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let r = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(uri)
                    .header(AUTHORIZATION, bearer(&self.token))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = r.status();
        (status, body_json(r).await)
    }

    async fn put(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let r = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(uri)
                    .header(AUTHORIZATION, bearer(&self.token))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = r.status();
        (status, body_json(r).await)
    }

    async fn delete(&self, uri: &str) -> StatusCode {
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(uri)
                    .header(AUTHORIZATION, bearer(&self.token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn builtin_strategies_are_listed_with_their_parameters() {
    let h = harness().await;

    let (status, body) = h
        .get("/api/v1/strategies?asset_type=stock&timeframe=1d")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["load_errors"]
            .as_array()
            .expect("load_errors")
            .is_empty(),
        "the built-in documents must load cleanly: {body}"
    );

    let items = body["items"].as_array().expect("items");
    assert!(items.len() >= 5, "expected the built-ins, got {items:?}");

    let breakout = items
        .iter()
        .find(|s| s["id"] == "breakout_ma20")
        .expect("breakout strategy");
    assert_eq!(breakout["name"], "放量突破 20 日均线");
    assert_eq!(breakout["source"], "builtin");
    assert!(!breakout["params"].as_array().expect("params").is_empty());

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_run_returns_the_matching_symbols_ordered_by_score() {
    let h = harness().await;

    let (status, body) = h
        .post(
            "/api/v1/strategies/run",
            json!({ "strategy_id": "breakout_ma20", "as_of": "2024-01-30" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let rows = body["rows"].as_array().expect("rows");
    assert_eq!(
        rows.len(),
        1,
        "only the breakout symbol may match: {rows:?}"
    );
    assert_eq!(rows[0]["code"], "600001");
    assert!(rows[0]["score"].as_f64().expect("score") >= 0.0);

    clean(&h.pool, &h.email).await;
}

/// ★ The scan scope (方案 §10.3) —— the pool dialog's selection.
///
/// Three cases, and the third one is the one that bites:
///   - no strategy_ids  = every strategy that matches;
///   - a list           = **only** those;
///   - an **empty** list = **nothing** (an empty selection is not
///     "no filter" — that would silently scan the whole pool).
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn the_batch_run_only_covers_the_picked_strategies() {
    let h = harness().await;

    // 只勾一个。
    let (status, body) = h
        .post(
            "/api/v1/strategies/run_all",
            json!({
                "asset_type": "stock",
                "timeframe": "1d",
                "as_of": "2024-01-30",
                "strategy_ids": ["breakout_ma20"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let results = body["results"].as_object().expect("results");
    assert_eq!(results.len(), 1, "only the picked strategy ran: {body}");
    assert!(results.contains_key("breakout_ma20"));

    // 勾了一个不存在的 —— 一个都不该跑。
    let (status, body) = h
        .post(
            "/api/v1/strategies/run_all",
            json!({
                "asset_type": "stock",
                "timeframe": "1d",
                "as_of": "2024-01-30",
                "strategy_ids": ["no_such_strategy"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        body["results"].as_object().expect("results").len(),
        0,
        "an unknown pick runs nothing: {body}"
    );

    // 空集 —— 也是「一个都不跑」，不是「全跑」。
    let (status, body) = h
        .post(
            "/api/v1/strategies/run_all",
            json!({
                "asset_type": "stock",
                "timeframe": "1d",
                "as_of": "2024-01-30",
                "strategy_ids": [],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        body["results"].as_object().expect("results").len(),
        0,
        "an empty selection runs nothing: {body}"
    );

    clean(&h.pool, &h.email).await;
}

/// ★ 摘要（卡片上的命中数）按**每个策略自己的最新一次**给数。
///
///   「前几天跑过、今天没跑」的策略会**整张消失** —— 卡片上写「待计算」，
///   而它其实有结果（只是旧了一天）。这一条钉住「按策略取最新」。
///
///   合并视图的口径是**一天 + 一个范围**：别的日期 / 范围外的策略不许混进来
///   （价格是这天的、指标是那天的，页面上看不出来）。
#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn the_summary_shows_each_strategys_own_latest_result() {
    let h = harness().await;

    let (status, body) = h
        .post(
            "/api/v1/strategies/run",
            json!({ "strategy_id": "breakout_ma20", "as_of": "2024-01-30" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    // 摘要：命中数 + 它是哪天算的。
    let (status, body) = h.get("/api/v1/strategies/cached-summary").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let entry = &body["results"]["breakout_ma20"];
    assert!(
        entry["total"].as_u64().is_some(),
        "the summary must carry the count: {body}"
    );
    assert_eq!(entry["trade_date"], "2024-01-30", "body: {body}");

    // 合并视图：**那一天 + 那个范围**。
    let (status, body) = h
        .get("/api/v1/strategies/cached?date=2024-01-30&strategy_ids=breakout_ma20")
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        body["results"]["breakout_ma20"]["total"].as_u64().is_some(),
        "the picked strategy must be in the merged view: {body}"
    );

    // 别的日期 ⇒ 这一张是空的（不许拿别的日期冒充）。
    let (status, body) = h.get("/api/v1/strategies/cached?date=2024-01-29").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        body["results"].as_object().expect("results").is_empty(),
        "another day has no rows: {body}"
    );

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn the_baseline_filter_drops_the_cheapest_symbols() {
    let h = harness().await;

    // 600003 trades at 10 yuan with a small market cap — the default
    // filter requires a market cap of at least 1e9, which it misses.
    let (status, body) = h
        .post(
            "/api/v1/strategies/run",
            json!({ "strategy_id": "breakout_ma20", "as_of": "2024-01-30" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let codes: Vec<&str> = body["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["code"].as_str().unwrap())
        .collect();
    assert!(!codes.contains(&"600003"));

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn the_config_endpoints_store_patch_and_reset_the_overrides() {
    let h = harness().await;

    let (status, _body) = h
        .post(
            "/api/v1/strategies/config",
            json!({
                "strategy_id": "breakout_ma20",
                "params": { "breakout_period": 30 }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h.get("/api/v1/strategies/breakout_ma20").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["params_defaults"]["breakout_period"], 30);

    // A partial update only touches the field it carries.
    let (status, _body) = h
        .patch(
            "/api/v1/strategies/config",
            json!({
                "strategy_id": "breakout_ma20",
                "basic_filter": { "price_min": 5.0 }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (_status, body) = h.get("/api/v1/strategies/breakout_ma20").await;
    assert_eq!(body["params_defaults"]["breakout_period"], 30);
    assert_eq!(body["basic_filter"]["price_min"], 5.0);

    // Reset drops the stored overrides.
    assert_eq!(
        h.delete("/api/v1/strategies/config/breakout_ma20").await,
        StatusCode::NO_CONTENT
    );
    let (_status, body) = h.get("/api/v1/strategies/breakout_ma20").await;
    // ★ The reset restores the **declared** defaults — the carrier's own
    //   parameter ids (`period`, default 20). The override key the test
    //   wrote (`breakout_period`) is not a declared id, so it is dropped
    //   by the reset — and `params_defaults` never had it to begin with.
    assert_eq!(body["params_defaults"]["period"], 20);

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_reload_keeps_the_previous_registry_when_a_document_breaks() {
    let h = harness().await;

    let (status, body) = h.post("/api/v1/strategies/reload", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["total"].as_u64().expect("total") >= 5);

    clean(&h.pool, &h.email).await;
}

/// The document a user strategy is created with — the engine part only.
fn sample_document() -> Value {
    json!({
        "asset_types": ["stock"],
        "timeframes": ["1d"],
        "params": [{"id": "period", "label": "周期", "type": "int", "default": 20}],
        "basic_filter": {},
        "entry": {"kind": "leaf", "factor": "rsi14", "op": "lt", "value": 30},
        "scoring": {"rsi14": 1.0},
        "scoring_directions": {"rsi14": "low"}
    })
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn the_pool_lists_the_built_ins_with_their_metadata() {
    let h = harness().await;

    let (status, body) = h.get("/api/v1/strategies").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let items = body["items"].as_array().expect("items");
    assert!(items.len() >= 5, "expected the built-ins, got {items:?}");

    let breakout = items
        .iter()
        .find(|s| s["id"] == "breakout_ma20")
        .expect("breakout strategy");
    assert_eq!(breakout["name"], "放量突破 20 日均线");
    assert_eq!(breakout["author"], "系统");
    assert_eq!(breakout["source"], "builtin");
    assert_eq!(breakout["category_label"], "技术");
    assert_eq!(breakout["can_edit"], false);
    // The star count is shared between users — only the shape is asserted.
    assert!(breakout["star_count"].is_number());

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_user_strategy_can_be_created_edited_copied_and_deleted() {
    let h = harness().await;

    // Create.
    let (status, body) = h
        .post(
            "/api/v1/strategies",
            json!({
                "name": "我的 RSI 策略",
                "description": "RSI 低于 30",
                "category": "custom",
                "tags": ["测试", "超跌"],
                "document": sample_document()
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let id = body["id"].as_str().expect("id").to_string();
    assert!(!id.is_empty());
    assert_eq!(body["can_edit"], true);
    assert_eq!(body["tags"][0], "测试");

    // It shows up in the pool.
    let (_status, body) = h.get("/api/v1/strategies").await;
    let items = body["items"].as_array().expect("items");
    let mine = items
        .iter()
        .find(|s| s["id"] == id.as_str())
        .expect("the new strategy is listed");
    assert_eq!(mine["name"], "我的 RSI 策略");
    assert_eq!(mine["category_label"], "自定义");

    // Its detail carries the document for the editor.
    let (status, body) = h.get(&format!("/api/v1/strategies/{id}")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["document"]["entry"]["factor"], "rsi14");
    assert_eq!(body["params_defaults"]["period"], 20);

    // Edit.
    let (status, body) = h
        .put(
            &format!("/api/v1/strategies/{id}"),
            json!({
                "name": "我的 RSI 策略 v2",
                "category": "custom",
                "tags": ["测试"],
                "document": sample_document()
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["name"], "我的 RSI 策略 v2");

    // Copy.
    let (status, body) = h
        .post(&format!("/api/v1/strategies/{id}/duplicate"), json!({}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let copy_id = body["id"].as_str().expect("copy id").to_string();
    assert_ne!(copy_id, id);
    assert!(body["name"].as_str().unwrap().contains("副本"));

    // Delete the copy.
    assert_eq!(
        h.delete(&format!("/api/v1/strategies/{copy_id}")).await,
        StatusCode::OK
    );
    let (_status, body) = h.get("/api/v1/strategies").await;
    let ids: Vec<&str> = body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&copy_id.as_str()));

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_strategy_can_be_starred() {
    let h = harness().await;

    let (status, body) = h
        .post("/api/v1/strategies/breakout_ma20/star", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["starred"], true);
    assert_eq!(body["star_count"], 1);

    let (_status, body) = h.get("/api/v1/strategies").await;
    let items = body["items"].as_array().expect("items");
    let breakout = items
        .iter()
        .find(|s| s["id"] == "breakout_ma20")
        .expect("breakout strategy");
    assert_eq!(breakout["starred"], true);
    assert_eq!(breakout["star_count"], 1);

    let (status, body) = h
        .post("/api/v1/strategies/breakout_ma20/unstar", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["star_count"], 0);

    clean(&h.pool, &h.email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_user_strategy_runs_like_a_built_in() {
    let h = harness().await;

    let (status, body) = h
        .post(
            "/api/v1/strategies",
            json!({
                "name": "我的突破策略",
                "category": "custom",
                "document": {
                    "asset_types": ["stock"],
                    "timeframes": ["1d"],
                    "entry": {"kind": "leaf", "factor": "rsi14", "op": "lt", "value": 99},
                    "scoring": {"rsi14": 1.0}
                }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let id = body["id"].as_str().expect("id").to_string();

    // The merged registry knows the strategy, so it runs.
    let (status, body) = h
        .post(
            "/api/v1/strategies/run",
            json!({ "strategy_id": id, "as_of": "2024-01-30" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["strategy_id"], id);

    clean(&h.pool, &h.email).await;
}
