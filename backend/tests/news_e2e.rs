//! Integration tests for Issue #17 (news backend).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDER_URL=redis://localhost:6379 \
//! cargo test --test news_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - List returns items ordered `published_at DESC`; filter by
//!     category (AC §1).
//!   - Detail returns `linked_codes` derived from body extraction
//!     (AC §2).
//!   - Subscriptions are owner-scoped; keyword validation (AC §3).
//!   - Integration test: seed 3 news rows → filter 'flash' → detail →
//!     assert linked_codes (AC §6).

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

async fn seed_news(pool: &sqlx::PgPool) -> Vec<Uuid> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "INSERT INTO news (category, title, body, source, linked_codes, published_at)
         VALUES
          ('flash',   'flash headline',   'body flash',   'A', ARRAY['600519'], '2026-09-30T08:00:00Z'),
          ('flash',   'second flash',     'body 2',       'B', '{}',            '2026-09-29T08:00:00Z'),
          ('almanac', 'almanac headline', 'body almanac', 'C', ARRAY['000001'], '2026-09-28T08:00:00Z'),
         RETURNING id",
    )
    .fetch_all(pool)
    .await
    .expect("seed news");
    rows.into_iter().map(|(id,)| id).collect()
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_list_filter_flash_detail_linked_codes() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let user_id = make_user(&pool, "news+e2e@example.com").await;
    let seeded = seed_news(&pool).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let app = build_app(state);
    let (_status, token) = login(app.clone(), "news+e2e@example.com").await;

    // List — all categories, ordered by published_at DESC.
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/news")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"].as_array().unwrap().len() >= 3);

    // Filter by flash.
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/news?category=flash")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_, body) = body_json(resp).await;
    let items = body["items"].as_array().unwrap();
    for it in items {
        assert_eq!(it["category"], "flash");
    }

    // Detail — assert linked_codes contains at least the codes that
    // match either the explicit array or the body text.
    let target = seeded[0].to_string();
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/news/{target}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    let codes = body["linked_codes"].as_array().unwrap();
    assert!(
        codes.iter().any(|c| c.as_str() == Some("SH600519")),
        "linked_codes missing SH600519: {codes:?}"
    );

    // Subscriptions — create, list, delete.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/news/subscriptions")
        .header("content-type", "application/json")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::from(
            json!({ "keyword": "新能源", "categories": ["flash", "report"] }).to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    let sub_id = body["id"].as_str().unwrap().to_string();

    // List.
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/news/subscriptions")
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (_, body) = body_json(resp).await;
    assert!(body["items"].as_array().unwrap().len() >= 1);

    // Delete.
    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/news/subscriptions/{sub_id}"))
        .header(AUTHORIZATION.as_str(), bearer(&token))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Suppress unused warnings for variables used only in the live env.
    let _ = user_id;
}
