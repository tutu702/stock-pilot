//! Integration tests for Issue #5 (Settings).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test settings_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - GET  /api/v1/settings lazy-creates the row with SPEC §3.2 defaults
//!   - PATCH /api/v1/settings applies partial updates; unknown field → 400
//!   - AES-256-GCM: cipher column is opaque in the database; GET never
//!     returns the plaintext API key (returns `has_api_key: bool`)
//!   - POST /api/v1/settings/risk-ack stamps `risk_acknowledged_at`
//!   - DTO never carries api_key / api_key_cipher / api_key_iv

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

/// Insert a fresh user directly so we don't need to round-trip through
/// the verify-code flow. The settings row is created lazily by `GET`.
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

async fn clean(pool: &sqlx::PgPool, email: &str) {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
}

async fn body(resp: axum::response::Response) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap()
}

fn build_app(state: stock_pilot::AppState) -> axum::Router {
    stock_pilot::build_router(state)
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_get_settings_lazy_creates_with_defaults() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("settings+{}@example.com", uuid::Uuid::new_v4());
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
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/settings")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body(r).await;

    // SPEC §3.2 + Issue #5 AC defaults.
    assert_eq!(b["preference"]["theme"], "system");
    assert_eq!(b["preference"]["language"], "zh-CN");
    assert_eq!(b["preference"]["refresh_interval"], 3);
    assert_eq!(b["data_source"]["primary"], "tickflow");
    assert_eq!(b["ai_config"]["has_api_key"], false);
    assert_eq!(b["account"]["nickname"], "tester");

    // The DB row should now exist (lazy-create confirmed).
    let row_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row_count, 1, "GET must have lazy-created the settings row");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_patch_rejects_unknown_top_level_field() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("patchbad+{}@example.com", uuid::Uuid::new_v4());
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
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/settings")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"unknown_key": 1}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let b = body(r).await;
    assert_eq!(b["code"], "validation.required");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_ai_api_key_is_encrypted_at_rest_and_opaque_in_get() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("aikey+{}@example.com", uuid::Uuid::new_v4());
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

    let plaintext = "sk-this-must-not-appear-in-the-database";

    // PATCH the AI config with a key.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/settings")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "ai_config": {
                            "provider": "openai_compat",
                            "api_key": plaintext,
                            "base_url": "https://api.example/v1",
                            "model": "gpt-4o-mini",
                            "temperature": 0.5,
                            "max_tokens": 1024
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 1) The plaintext MUST NOT appear in the database.
    let raw: (Option<Vec<u8>>, Option<Vec<u8>>) =
        sqlx::query_as("SELECT ai_api_key_cipher, ai_api_key_iv FROM settings WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (Some(cipher), Some(iv)) = (raw.0.as_ref(), raw.1.as_ref()) else {
        panic!("cipher/iv must be present after PATCH");
    };
    let cipher_str = String::from_utf8_lossy(cipher);
    assert!(
        !cipher_str.contains(plaintext),
        "plaintext API key leaked into the database"
    );

    // 2) GET must NOT include the cipher/iv/api_key fields.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/settings")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body(r).await;
    let ai = &b["ai_config"];
    assert_eq!(ai["has_api_key"], true);
    assert!(
        ai.get("api_key").is_none(),
        "plaintext must not be returned"
    );
    assert!(ai.get("api_key_cipher").is_none());
    assert!(ai.get("api_key_iv").is_none());

    // 3) Round-trip: the stored cipher must be well-formed ciphertext
    //    (plaintext length + 16-byte GCM tag).
    let mut iv_arr = [0u8; 12];
    iv_arr.copy_from_slice(iv);
    assert_eq!(cipher.len(), plaintext.len() + 16, "tag must be appended");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_risk_ack_stamps_timestamp() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("risk+{}@example.com", uuid::Uuid::new_v4());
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
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/settings/risk-ack")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body(r).await;
    assert!(b["risk_acknowledged_at"].is_string());

    let ts: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT risk_acknowledged_at FROM settings WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(ts.timestamp() > 0);

    clean(&pool, &email).await;
}
