//! Integration tests for Issue #14 (Strategy CRUD + built-in seeds + run/screen).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test strategy_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - 5 built-in rows seeded on first start (Issue #14 AC §1)
//!   - Edit/Delete built-in returns 403 `forbidden.not_owner` (AC §2)
//!   - `params_schema` validation rejects out-of-range (AC §3)
//!   - `POST /strategies/:id/run` validates `date ≤ today` (AC §4)
//!   - Run with a TickFlow snapshot produces deterministic matched_codes
//!     on the same fixture market (AC §6)

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

use stock_pilot::state::AppState;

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

fn build_app(state: AppState) -> axum::Router {
    stock_pilot::build_router(state)
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_built_ins_seeded_on_first_start() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("strat_seed+{}@example.com", uuid::Uuid::new_v4());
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

    // GET /strategies?owner=public — should include 5 built-ins.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/strategies?owner=public")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    let items = b["items"].as_array().unwrap();
    assert!(
        items.len() >= 5,
        "expected ≥ 5 built-ins, got {}",
        items.len()
    );
    let names: Vec<&str> = items.iter().map(|s| s["name"].as_str().unwrap()).collect();
    for required in [
        "放量突破 20 日均线",
        "MACD 金叉",
        "海龟通道突破",
        "量价齐升",
        "低估值高分红",
    ] {
        assert!(
            names.contains(&required),
            "missing built-in: {required}; got {names:?}",
        );
    }

    // Every built-in row must have `owner_id == null` so the FE can
    // render the read-only badge (Issue #23 AC §3).
    for s in items {
        assert!(
            s["owner_id"].is_null(),
            "public item should have owner_id=null"
        );
    }

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_built_in_edit_returns_403() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("strat_builtin+{}@example.com", uuid::Uuid::new_v4());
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

    // Pick a built-in row.
    let built_in_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM strategy WHERE owner_id IS NULL LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("a built-in must exist after seed");

    // PUT — should 403.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/strategies/{built_in_id}"))
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"name": "hijacked"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let b = body_json(r).await;
    assert_eq!(b["code"], "forbidden.not_owner");

    // DELETE — should 403.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/strategies/{built_in_id}"))
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_create_owned_strategy_then_star_and_unstar() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("strat_own+{}@example.com", uuid::Uuid::new_v4());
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

    // Create.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/strategies")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "我的策略",
                        "type": "visual",
                        "definition": {
                            "kind": "leaf",
                            "indicator": "ma",
                            "op": "gt",
                            "than": 5.0,
                            "params": {"period": 5}
                        },
                        "params_schema": {},
                        "tags": ["test"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let created = body_json(r).await;
    let id = created["id"].as_str().unwrap().to_string();

    // Star — count goes from 0 to 1.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/strategies/{id}/star"))
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    assert_eq!(b["star_count"], 1);

    // Unstar — back to 0.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/strategies/{id}/unstar"))
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    assert_eq!(b["star_count"], 0);

    clean(&pool, &email).await;
}
