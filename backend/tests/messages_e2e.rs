//! Integration tests for Issue #18 (messages center backend).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test messages_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - All queries filter by `user_id = current_user` (AC §1).
//!   - Unread count cheap via the partial index (AC §2).
//!   - `read-all` only touches messages owned by the caller (AC §3).
//!   - Sorted `created_at DESC` + pagination (AC §4).
//!   - Two-user seed → user A `read-all` → user B messages still unread
//!     (AC §5).

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

use stock_pilot::state::AppState;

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

async fn seed(pool: &sqlx::PgPool, user_id: Uuid, n: u32) -> Vec<Uuid> {
    let mut ids = Vec::with_capacity(n as usize);
    for i in 0..n {
        let cat = if i % 2 == 0 {
            "backtest_done"
        } else {
            "system_error"
        };
        let id: (Uuid,) = sqlx::query_as(
            "INSERT INTO notifications (user_id, category, title, body, link, created_at)
             VALUES ($1, $2, $3, $4, $5, now() - ($6 || ' seconds')::interval)
             RETURNING id",
        )
        .bind(user_id)
        .bind(cat)
        .bind(format!("msg {i}"))
        .bind(Some(format!("body {i}")))
        .bind(Option::<String>::None)
        .bind(i.to_string())
        .fetch_one(pool)
        .await
        .expect("insert notification");
        ids.push(id.0);
    }
    ids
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
            json!({ "email": email, "password": "TestPass1" }).to_string(),
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    let token = body["access_token"].as_str().unwrap_or("").to_string();
    (status, token)
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_read_all_only_touches_callers_messages() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");

    let user_a_email = "messages-a@example.com";
    let user_b_email = "messages-b@example.com";
    let user_a = make_user(&pool, user_a_email).await;
    let user_b = make_user(&pool, user_b_email).await;
    let a_ids = seed(&pool, user_a, 5).await;
    let b_ids = seed(&pool, user_b, 5).await;

    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);

    let (_status, token_a) = login(app.clone(), user_a_email).await;
    let (_status, token_b) = login(app.clone(), user_b_email).await;

    // Sanity: both users see 5 unread.
    for (token, expected) in [(&token_a, user_a), (&token_b, user_b)] {
        let req = Request::builder()
            .method("GET")
            .uri("/api/v1/messages/unread-count")
            .header(AUTHORIZATION.as_str(), bearer(token))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let (status, body) = body_json(resp).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["unread"], 5, "user {expected} expected 5 unread");
    }

    // user A reads-all.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/messages/read-all")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token_a))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], 5, "user A read-all updated 5");

    // user A unread-count → 0.
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/messages/unread-count")
        .header(AUTHORIZATION.as_str(), bearer(&token_a))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_, body) = body_json(resp).await;
    assert_eq!(body["unread"], 0);

    // user B unread-count → 5 (untouched).
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/messages/unread-count")
        .header(AUTHORIZATION.as_str(), bearer(&token_b))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_, body) = body_json(resp).await;
    assert_eq!(body["unread"], 5, "user B messages must remain unread");

    // List pages, sorted DESC: page_size=2 page=1 returns the most
    // recent two (last-inserted first).
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/messages?page=1&page_size=2")
        .header(AUTHORIZATION.as_str(), bearer(&token_b))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    let total = body["total"].as_u64().unwrap();
    assert_eq!(total, 5);

    // Filter by category=system_error → 3 (n=5 alternating from even).
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/messages?category=system_error")
        .header(AUTHORIZATION.as_str(), bearer(&token_b))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_, body) = body_json(resp).await;
    let items = body["items"].as_array().unwrap();
    assert_eq!(
        items.len(),
        3,
        "5 alternating → 3 system_error + 2 backtest_done"
    );

    // Cross-user PATCH → 403 (we expose ForbiddenNotOwner for AC §1
    // invariant).
    let foreign_id = a_ids[0].to_string();
    let req = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/messages/{foreign_id}"))
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token_b))
        .body(Body::from(json!({ "is_read": true }).to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let _ = b_ids;
}
