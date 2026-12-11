//! Integration tests for the "factor -> strategy" endpoint (方案 §11.3).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stock_pilot \
//! cargo test --test from_factor_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - a factor becomes a **runnable** carrier on disk
//!   - generating twice does **not** overwrite the first one
//!   - an unknown factor and a factor the strategy engine cannot
//!     materialise are both refused

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

const FIXTURE_EMAIL: &str = "fromfactor+e2e@example.com";
const FIXTURE_PASSWORD: &str = "TestPass1";

async fn body_json(resp: axum::response::Response) -> (StatusCode, Value) {
    use axum::body::to_bytes;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 65_536).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v)
}

async fn make_user(pool: &sqlx::PgPool, email: &str) -> Uuid {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
    let hash = bcrypt::hash(FIXTURE_PASSWORD, 4).expect("hash");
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

async fn login(app: axum::Router, email: &str) -> String {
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
    assert_eq!(status, StatusCode::OK, "login failed: {body}");
    body["access_token"].as_str().unwrap_or("").to_string()
}

async fn generate(app: axum::Router, token: &str, payload: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/strategies/from-factor")
        .header("content-type", "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    body_json(resp).await
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn a_factor_becomes_a_strategy_and_the_second_one_does_not_overwrite_it() {
    let _ = dotenvy::dotenv();

    // A throw-away strategy root — the test must not touch the repo's
    // own carriers.
    let root = std::env::temp_dir().join(format!("stock-pilot-from-factor-{}", Uuid::new_v4()));
    std::fs::create_dir_all(root.join("custom")).expect("mkdir");
    std::env::set_var("STRATEGY_DIR", &root);

    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    make_user(&pool, FIXTURE_EMAIL).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = stock_pilot::build_router(state);
    let token = login(app.clone(), FIXTURE_EMAIL).await;
    assert!(!token.is_empty());

    // --- the first one --------------------------------------------------
    let (status, body) = generate(
        app.clone(),
        &token,
        json!({ "factor_id": "rsi14", "direction": "low", "top_rank": 20 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["slug"], "f_rsi14");
    assert_eq!(body["direction"], "low");
    assert_eq!(body["run_defaults"]["max_holdings"], 20);
    assert!(
        body["mapping"].as_array().map(|v| v.len()).unwrap_or(0) >= 2,
        "the mapping must spell out the plan's parameter difference"
    );

    // The carrier is on disk and it is a real strategy.
    let path = root.join("custom").join("f_rsi14.py");
    let source = std::fs::read_to_string(&path).expect("the carrier");
    assert!(source.contains("\"rsi14\""), "{source}");
    assert!(source.contains("def filter("), "{source}");
    assert!(source.contains("def filter_exit("), "{source}");
    assert!(source.contains(".over(\"date\")"), "{source}");

    // --- the second one must not overwrite the first --------------------
    let (status, body) = generate(
        app.clone(),
        &token,
        json!({ "factor_id": "rsi14", "direction": "low" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["slug"], "f_rsi14_2");
    assert!(root.join("custom").join("f_rsi14_2.py").exists());
    // The first carrier is untouched.
    let first = std::fs::read_to_string(&path).expect("the first carrier");
    assert_eq!(first, source);

    // --- the refusals ----------------------------------------------------
    let (status, body) = generate(
        app.clone(),
        &token,
        json!({ "factor_id": "nosuchfactor", "direction": "low" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "factor.unknown");

    // A factor the **strategy engine** cannot materialise — the platform
    // has columns the strategy side does not.
    let (status, body) = generate(
        app.clone(),
        &token,
        json!({ "factor_id": "prev_close", "direction": "low" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let _ = std::fs::remove_dir_all(&root);
}
