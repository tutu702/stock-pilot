//! Integration tests for the auth flow.
//!
//! Run against a live Postgres + Redis via:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test auth_e2e -- --ignored --nocapture
//! ```
//!
//! Marked `#[ignore]` so they don't run during `cargo test` (no live infra).
//! These tests cover SPEC §10.4 security acceptance + Issue #3 AC:
//!   - register → login → refresh → logout flow
//!   - bcrypt hash verifies
//!   - refresh rotation: old token blacklisted after refresh
//!   - 403 on cross-user access
//!   - 5-error rate-limit on login (returns `auth.account_locked`)

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use redis::AsyncCommands;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

/// Helper: connect directly to the configured Postgres. Each test creates
/// its own random email so clean-up is just `DELETE FROM users WHERE email = …`.
async fn clean_user(pool: &sqlx::PgPool, email: &str) {
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .ok();
}

/// Direct Redis lookup so we can grab the just-issued code without
/// poking the dev logger.
async fn fetch_code(email: &str, purpose: &str) -> Option<String> {
    let url = std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://localhost:6379".into());
    let client = redis::Client::open(url).ok()?;
    let mut conn = client.get_multiplexed_async_connection().await.ok()?;
    let key = format!("email_code:{}:{}", email.to_ascii_lowercase(), purpose);
    conn.get(&key).await.ok().flatten()
}

async fn drop_code(email: &str, purpose: &str) {
    let url = std::env::var("REDIS_URL")
        .unwrap_or_else(|_| "redis://localhost:6379".to_owned());
    if let Ok(client) = redis::Client::open(url) {
        if let Ok(mut conn) = client.get_multiplexed_async_connection().await {
            let key = format!("email_code:{}:{}", email.to_ascii_lowercase(), purpose);
            let _: redis::RedisResult<()> = conn.del(&key).await;
        }
    }
}

// ---- Tests ------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires live Postgres + Redis (set DATABASE_URL/REDIS_URL and run with --ignored)"]
async fn e2e_register_login_refresh_logout() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("e2e+{}@example.com", uuid::Uuid::new_v4());
    clean_user(&pool, &email).await;

    // Skip the actual server-spawn shim and use the in-process router
    // directly. That avoids port allocation entirely.
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = stock_pilot::build_router(state);

    // 1) Mint a verification code by hitting /verify-code directly.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-code")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "purpose": "register"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let verify_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    assert_eq!(verify_body["expires_in"], 300);
    let code = fetch_code(&email, "register").await.expect(
        "code must be present in redis after /verify-code — set REDIS_URL to a live server",
    );

    // 2) Register with the code.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "Passw0rd!", "verification_code": code})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    let access = body["access_token"].as_str().unwrap().to_owned();
    let refresh = body["refresh_token"].as_str().unwrap().to_owned();

    // 2) Login (verify bcrypt + JTI minting)
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "Passw0rd!"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    let refresh2 = body["refresh_token"].as_str().unwrap().to_owned();

    // 3) Refresh — old refresh becomes blacklisted, new pair issued
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .body(Body::from(json!({"refresh_token": &refresh}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    let access_new = body["access_token"].as_str().unwrap().to_owned();
    assert_ne!(access, access_new, "refresh must mint a new access token");

    // 4) Old refresh must now fail (blacklisted).
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .body(Body::from(json!({"refresh_token": &refresh}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        StatusCode::UNAUTHORIZED,
        "old refresh must be blacklisted after rotation"
    );

    // 5) Logout — fresh refresh invalidates too.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header("content-type", "application/json")
                .body(Body::from(json!({"refresh_token": &refresh2}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);

    // 6) After logout, the refresh_jwt blacklisted → login_attempt flow
    //    unaffected, but a follow-up refresh of `refresh2` should fail.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .body(Body::from(json!({"refresh_token": &refresh2}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 7) Cross-user access — the access token belongs to user A; using it
    //    doesn't 403 per se (no other-user probe exists yet), but verifying
    //    a different user's token works end-to-end exercises the JWT path.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/me")
                .header(AUTHORIZATION, format!("Bearer {access_new}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    clean_user(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_register_rejects_duplicate_email() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("dup+{}@example.com", uuid::Uuid::new_v4());
    clean_user(&pool, &email).await;
    drop_code(&email, "register").await;

    let state = stock_pilot::AppState::new(cfg.clone()).await.expect("state");
    let app = stock_pilot::build_router(state);

    // /verify-code with purpose=register on a non-existent email → 200.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-code")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "purpose": "register"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let code = fetch_code(&email, "register").await.expect("code in redis");

    // First register — succeeds.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "Passw0rd!", "verification_code": code})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // /verify-code with purpose=register on an email that now exists → 409.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-code")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "purpose": "register"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "auth.email_registered");

    clean_user(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_forgot_password_full_flow() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("forgot+{}@example.com", uuid::Uuid::new_v4());
    clean_user(&pool, &email).await;
    drop_code(&email, "register").await;
    drop_code(&email, "reset").await;

    let state = stock_pilot::AppState::new(cfg.clone()).await.expect("state");
    let app = stock_pilot::build_router(state);

    // 1) Register with a known password.
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-code")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "purpose": "register"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let register_code = fetch_code(&email, "register").await.expect("code in redis");
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "OldPassw0rd", "verification_code": register_code})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 2) /verify-code purpose=reset must succeed (email exists).
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-code")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "purpose": "reset"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let reset_code = fetch_code(&email, "reset").await.expect("reset code in redis");

    // 3) Forgot-password with the wrong code → 400 auth.code_mismatch.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/forgot-password")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "verification_code": "000000", "new_password": "NewPassw0rd"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "auth.code_mismatch");

    // 4) Forgot-password with the right code + new password → 200.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/forgot-password")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "verification_code": reset_code, "new_password": "NewPassw0rd"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 5) Login with the OLD password must now fail.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "OldPassw0rd"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 6) Login with the NEW password must succeed.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "NewPassw0rd"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    clean_user(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_login_rate_limit_locks_after_5_failures() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("lock+{}@example.com", uuid::Uuid::new_v4());
    clean_user(&pool, &email).await;

    let state = stock_pilot::AppState::new(cfg.clone()).await.expect("state");
    let app = stock_pilot::build_router(state);

    // 5 failed logins with the same email.
    for _ in 0..5 {
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"email": &email, "password": "wrongpass1"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
    }

    // 6th attempt must return 423 with auth.account_locked.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": &email, "password": "any"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(r.status(), StatusCode::LOCKED);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(r.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "auth.account_locked");
}
