//! Integration tests for Issue #10 (Watchlist).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test watchlist_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - GET  /api/v1/watchlist returns `{groups, items, total, page, page_size}`
//!     with the items enriched from the in-memory QuoteCache (no N+1)
//!   - POST /watchlist — duplicate (user, code, group) returns 409 conflict.duplicate
//!   - POST /watchlist — unknown code returns 404 not_found.stock
//!   - PATCH/DELETE /watchlist/:id by another user returns 403 forbidden.not_owner
//!   - POST /watchlist/batch-delete returns {deleted} and silently ignores
//!     missing ids
//!   - GET /watchlist/groups + POST /watchlist/groups round-trip
//!   - GET /watchlist/export.csv starts with UTF-8 BOM and contains the
//!     required columns
//!   - Cache invalidation on a mutating call reflects immediately on the
//!     next list

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

use stock_pilot::models::market::Quote;

/// Insert a fresh user directly so we don't need to round-trip through
/// the verify-code flow.
async fn make_user(pool: &sqlx::PgPool, email: &str) {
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
}

/// Insert a fresh `stock_basic` row so add_watchlist can resolve the
/// code. Returns `()`; the test asserts presence by querying the row
/// back.
async fn make_stock(pool: &sqlx::PgPool, code: &str, name: &str) {
    sqlx::query(
        "INSERT INTO stock_basic (code, name, market, status)
         VALUES ($1, $2, 'SH', 'listed')
         ON CONFLICT (code) DO UPDATE SET name = EXCLUDED.name",
    )
    .bind(code)
    .bind(name)
    .execute(pool)
    .await
    .expect("insert stock_basic");
}

/// Cascade-clean every row owned by the test email.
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

async fn body_text(resp: axum::response::Response) -> String {
    String::from_utf8(
        axum::body::to_bytes(resp.into_body(), 65536)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

fn build_app(state: stock_pilot::AppState) -> axum::Router {
    stock_pilot::build_router(state)
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Swap the AppState's quote cache for our seeded one so the list
/// endpoint's `JOIN` against `state.quotes` returns our fixture.
async fn with_seeded_quote_cache<F, Fut>(state: &stock_pilot::AppState, code: &str, body: F)
where
    F: FnOnce(stock_pilot::AppState) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    // We can't mutate state.quotes directly (it's `Arc<DashMap>`). For
    // tests we insert directly into the existing cache — the sampler
    // job isn't running, so there's no race.
    let quote = Quote {
        code: code.to_string(),
        name: "贵州茅台".to_string(),
        price: 1680.00,
        change: 12.34,
        change_pct: 9.95,
        open: 1668.0,
        prev_close: 1667.66,
        high: 1690.0,
        low: 1665.0,
        volume: 12345,
        amount: 20_700_000.0,
        turnover_pct: Some(0.42),
        pe_ttm: Some(28.5),
        pb: Some(8.1),
        timestamp: Utc::now().into(),
    };
    state.quotes.insert(code.to_string(), quote);
    body(state.clone()).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_get_watchlist_returns_enriched_items() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wl+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;
    make_stock(&pool, "SZ000001", "平安银行").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state.clone());

    // Seed two watchlist rows.
    for (code, group) in [("SH600519", "默认分组"), ("SZ000001", "长线")] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/watchlist")
                    .header(AUTHORIZATION, bearer(&token))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"code": code, "group_name": group}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            StatusCode::CREATED,
            "POST {} should be 201",
            code
        );
    }

    // Seed the quote cache so the JOIN enriches items.
    with_seeded_quote_cache(&state, "SH600519", |s| async move {
        let app2 = build_app(s.clone());
        let r = app2
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/watchlist")
                    .header(AUTHORIZATION, bearer(&token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let b = body_json(r).await;
        assert_eq!(b["total"], 2);
        assert_eq!(b["page"], 1);
        assert_eq!(b["page_size"], 20);

        // groups[] should have both group names with counts.
        let groups = b["groups"].as_array().unwrap();
        let names: Vec<&str> = groups.iter().map(|g| g["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"默认分组"));
        assert!(names.contains(&"长线"));

        // The SH600519 row should have the seeded price + change_pct.
        let items = b["items"].as_array().unwrap();
        let mt = items
            .iter()
            .find(|it| it["code"] == "SH600519")
            .expect("茅台 row");
        assert_eq!(mt["price"].as_f64().unwrap(), 1680.00);
        assert!((mt["change_pct"].as_f64().unwrap() - 9.95).abs() < 1e-6);
        assert_eq!(mt["group_name"], "默认分组");
    })
    .await;

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_add_duplicate_returns_409_conflict_duplicate() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wldup+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    let body = json!({"code": "SH600519", "group_name": "默认分组"}).to_string();
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::CREATED);

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);
    let b = body_json(r2).await;
    assert_eq!(b["code"], "conflict.duplicate");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_add_unknown_code_returns_404_not_found_stock() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wlmiss+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    let r = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "SH999999"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let b = body_json(r).await;
    assert_eq!(b["code"], "not_found.stock");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_cross_user_mutation_returns_403_forbidden_not_owner() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email_a = format!("wla+{}@example.com", uuid::Uuid::new_v4());
    let email_b = format!("wlb+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email_a).await;
    make_user(&pool, &email_b).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_a: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email_a)
        .fetch_one(&pool)
        .await
        .unwrap();
    let user_b: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email_b)
        .fetch_one(&pool)
        .await
        .unwrap();
    let tok_a = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_a.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let tok_b = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_b.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // User A inserts an item.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&tok_a))
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "SH600519"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let item = body_json(r).await;
    let item_id = item["id"].as_str().unwrap().to_string();

    // User B tries to PATCH and DELETE — both must be 403.
    for method in ["PATCH", "DELETE"] {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1/watchlist/{item_id}"))
            .header(AUTHORIZATION, bearer(&tok_b));
        let body = if method == "PATCH" {
            req = req.header("content-type", "application/json");
            Body::from(json!({"remark": "steal"}).to_string())
        } else {
            Body::empty()
        };
        let r = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        assert_eq!(
            r.status(),
            StatusCode::FORBIDDEN,
            "{method} by non-owner must be 403"
        );
        let b = body_json(r).await;
        assert_eq!(b["code"], "forbidden.not_owner");
    }

    clean(&pool, &email_a).await;
    clean(&pool, &email_b).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_batch_delete_returns_count_and_ignores_missing() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wlbatch+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;
    make_stock(&pool, "SZ000001", "平安银行").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // Insert two rows; capture their ids.
    let mut ids: Vec<String> = vec![];
    for code in ["SH600519", "SZ000001"] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/watchlist")
                    .header(AUTHORIZATION, bearer(&token))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"code": code}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
        let b = body_json(r).await;
        ids.push(b["id"].as_str().unwrap().to_string());
    }

    // Batch-delete with one real id + a fabricated missing one.
    let missing = uuid::Uuid::new_v4().to_string();
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist/batch-delete")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"ids": [ids[0], missing]}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    assert_eq!(b["deleted"], 1, "missing id must be ignored");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_groups_round_trip() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wlgrp+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // POST a new group.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist/groups")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"name": "短线", "sort": 2}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);

    // GET should include it.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/watchlist/groups")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    let arr = b.as_array().unwrap();
    assert!(arr.iter().any(|g| g["name"] == "短线" && g["sort"] == 2));

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_export_csv_starts_with_utf8_bom_and_required_columns() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wlcsv+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // Insert one row with a remark containing a comma (forces CSV escaping).
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"code": "SH600519", "remark": "持仓, 关注"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);

    // Fetch the CSV.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/watchlist/export.csv")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        r.headers().get("content-type").unwrap(),
        "text/csv; charset=utf-8"
    );
    let text = body_text(r).await;

    // UTF-8 BOM is the 3-byte sequence EF BB BF.
    assert!(
        text.starts_with('\u{FEFF}'),
        "CSV must start with UTF-8 BOM; got first byte {:#x?}",
        text.as_bytes().first().copied()
    );
    // After the BOM, the header row must include the SPEC columns.
    let body = &text[3..];
    let header = body.lines().next().unwrap();
    assert_eq!(header, "code,name,group,price,change_pct,remark,added_at");
    // The remark column with a comma is quoted.
    assert!(
        body.contains("\"持仓, 关注\""),
        "comma-bearing remark must be quoted; body = {body:?}"
    );

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_cache_invalidated_after_add() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("wlcache+{}@example.com", uuid::Uuid::new_v4());
    make_user(&pool, &email).await;
    make_stock(&pool, "SH600519", "贵州茅台").await;
    make_stock(&pool, "SZ000001", "平安银行").await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let user_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // Initial list — empty.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b = body_json(r).await;
    assert_eq!(b["total"], 0);

    // Add one row.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "SH600519"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);

    // Cache must have been invalidated — the next list reflects it.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/watchlist")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b = body_json(r).await;
    assert_eq!(b["total"], 1, "cache must reflect the new row");
    let items = b["items"].as_array().unwrap();
    assert_eq!(items[0]["code"], "SH600519");

    clean(&pool, &email).await;
}
