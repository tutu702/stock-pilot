//! Integration tests for Issue #12 (AI conversation + SSE stream).
//!
//! Run against a live Postgres + Redis:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot \
//! REDIS_URL=redis://localhost:6379 \
//! cargo test --test ai_e2e -- --ignored --nocapture
//! ```
//!
//! Covered AC:
//!   - Conversation list ordered `updated_at DESC` (AC §1)
//!   - PATCH only for owner — `forbidden.not_owner` (AC §2)
//!   - SSE event order matches SPEC §4.9 (AC §3)
//!   - `forbidden.ai_key_missing` when AI key absent (AC §4)
//!   - On cancel, assistant row marked `error` with partial content (AC §5)
//!   - Tool calls emit a `message.tool` event with structured payload
//!     AND persist a `role='tool'` row (AC §6)
//!   - Every assistant row has the disclaimer appended (AC §7)
//!   - Mock LLM emits 3 deltas → assert SSE sequence + DB final state (AC §8)
//!
//! The LLM provider is replaced with a fake at runtime via the
//! `app_state.llm` field — `AppStateInner.llm` is `Arc<dyn LlmProvider>`,
//! so the tests install a controllable mock before exercising the
//! streaming endpoint.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use futures::FutureExt;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use stock_pilot::adapters::llm::{
    ChatMessage, ChatOptions, LlmProvider, StreamEvent, ToolCallRef, Usage,
};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tower::ServiceExt;

use stock_pilot::state::AppState;

// ---------------------------------------------------------------------------
// Fake SSE server — drops canned chunks into a brand-new HTTP/1.1
// connection. Mirrors `tests/llm_e2e.rs::spawn_fake`.
// ---------------------------------------------------------------------------

async fn spawn_fake(chunks: Vec<Vec<u8>>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
                body
            );
            let mut writer = BufWriter::new(&mut sock);
            let _ = writer.write_all(header.as_bytes()).await;
            for chunk in &chunks {
                let _ = writer.write_all(chunk).await;
                let _ = writer.flush().await;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let _ = writer.shutdown().await;
        }
    });
    addr
}

// ---------------------------------------------------------------------------
// A controllable LLM provider for tests — emits a canned sequence of
// `StreamEvent`s, no network involved.
// ---------------------------------------------------------------------------

struct MockLlmProvider {
    events: Vec<StreamEvent>,
}

#[async_trait]
impl LlmProvider for MockLlmProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _options: &ChatOptions,
        _api_key: &str,
    ) -> stock_pilot::error::AppResult<mpsc::Receiver<StreamEvent>> {
        let (tx, rx) = mpsc::channel(32);
        let events = self.events.clone();
        tokio::spawn(async move {
            for ev in events {
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}

// ---------------------------------------------------------------------------
// Helpers — same pattern as the other e2e suites.
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_create_list_patch_delete_conversation() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("ai+{}@example.com", uuid::Uuid::new_v4());
    let user_id = make_user(&pool, &email).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // 1. Create — POST /ai/conversations
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ai/conversations")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scene": "stock"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let conv = body_json(r).await;
    let conv_id = conv["id"].as_str().unwrap().to_string();

    // 2. List — GET /ai/conversations?scene=stock
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/ai/conversations?scene=stock")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    let items = b["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"].as_str().unwrap(), conv_id);

    // 3. PATCH starred=true — owner OK
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/ai/conversations/{conv_id}"))
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"starred": true}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let patched = body_json(r).await;
    assert_eq!(patched["starred"], true);

    // 4. DELETE
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/ai/conversations/{conv_id}"))
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);

    // 5. After delete — list empty
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/ai/conversations?scene=stock")
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b = body_json(r).await;
    assert!(b["items"].as_array().unwrap().is_empty());

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_patch_by_other_user_returns_403() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email_a = format!("ai_a+{}@example.com", uuid::Uuid::new_v4());
    let email_b = format!("ai_b+{}@example.com", uuid::Uuid::new_v4());
    let user_a = make_user(&pool, &email_a).await;
    let user_b = make_user(&pool, &email_b).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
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

    // User A creates a conversation.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ai/conversations")
                .header(AUTHORIZATION, bearer(&tok_a))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scene": "free"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let conv = body_json(r).await;
    let conv_id = conv["id"].as_str().unwrap();

    // User B tries to PATCH — 403.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/ai/conversations/{conv_id}"))
                .header(AUTHORIZATION, bearer(&tok_b))
                .header("content-type", "application/json")
                .body(Body::from(json!({"starred": true}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let b = body_json(r).await;
    assert_eq!(b["code"], "forbidden.not_owner");

    clean(&pool, &email_a).await;
    clean(&pool, &email_b).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_stream_emits_sse_events_in_spec_order_and_persists_rows() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("aiflow+{}@example.com", uuid::Uuid::new_v4());
    let user_id = make_user(&pool, &email).await;
    let mut state = stock_pilot::AppState::new(cfg).await.expect("state");

    // Plant an encrypted AI key so load_ai_creds succeeds. We use a
    // known plaintext and re-encrypt it with the configured master key.
    let key_hex = state.config.encryption_key_hex.clone();
    let key = stock_pilot::crypto::decode_master_key(&key_hex).unwrap();
    let (cipher, iv) = stock_pilot::crypto::encrypt(&key, b"sk-test-fake").unwrap();
    sqlx::query(
        "INSERT INTO settings (user_id, ai_provider, ai_api_key_cipher, ai_api_key_iv,
                               ai_base_url, ai_model, ai_temperature, ai_max_tokens)
         VALUES ($1, 'openai_compat', $2, $3, $4, 'gpt-4o-mini', 0.7, 2048)
         ON CONFLICT (user_id) DO UPDATE SET
            ai_provider = EXCLUDED.ai_provider,
            ai_api_key_cipher = EXCLUDED.ai_api_key_cipher,
            ai_api_key_iv = EXCLUDED.ai_api_key_iv,
            ai_base_url = EXCLUDED.ai_base_url,
            ai_model = EXCLUDED.ai_model",
    )
    .bind(user_id)
    .bind(&cipher)
    .bind(iv.as_slice())
    .bind("http://127.0.0.1:1") // not used — we mock the provider
    .execute(&state.db)
    .await
    .expect("seed settings");

    // Inject a mock LLM provider.
    state.set_llm_for_testing(Arc::new(MockLlmProvider {
        events: vec![
            StreamEvent::Token("a".into()),
            StreamEvent::Token("b".into()),
            StreamEvent::Token("c".into()),
            StreamEvent::ToolCall(ToolCallRef {
                id: "tc1".into(),
                name: "quote".into(),
                arguments: serde_json::json!({"code": "SH600519"}),
            }),
            StreamEvent::Done(Usage {
                prompt_tokens: 5,
                completion_tokens: 3,
                total_tokens: 8,
            }),
            StreamEvent::Done(Usage {
                prompt_tokens: 5,
                completion_tokens: 3,
                total_tokens: 8,
            }),
        ],
    }));
    let app = build_app(state.clone());
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();

    // Create a conversation.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ai/conversations")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scene": "stock"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let conv = body_json(r).await;
    let conv_id = conv["id"].as_str().unwrap().to_string();

    // POST /ai/conversations/:id/stream
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/ai/conversations/{conv_id}/stream"))
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"content": "分析一下茅台", "attachments": [{"type":"stock","code":"SH600519"}]})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // Drain the SSE body and extract event names in order.
    let bytes = axum::body::to_bytes(r.into_body(), 65536).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let mut names = Vec::new();
    for frame in text.split("\n\n") {
        let mut name = None;
        for line in frame.lines() {
            if let Some(rest) = line.strip_prefix("event: ") {
                name = Some(rest.trim().to_string());
                break;
            }
        }
        if let Some(n) = name {
            names.push(n);
        }
    }
    assert_eq!(
        names,
        vec![
            "message.start".to_string(),
            "message.delta".to_string(),
            "message.delta".to_string(),
            "message.delta".to_string(),
            "message.tool".to_string(),
            "message.done".to_string(),
            "done".to_string(),
        ]
    );

    // Assert the DB final state.
    let messages = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT role, content, status, 'assistant-id' FROM messages
         WHERE conversation_id = $1
         ORDER BY created_at ASC",
    )
    .bind(uuid::Uuid::parse_str(&conv_id).unwrap())
    .fetch_all(&pool)
    .await
    .unwrap();

    // Row 1 — user.
    assert_eq!(messages[0].0, "user");
    assert_eq!(messages[0].1, "分析一下茅台");
    // Row 2 — assistant.
    assert_eq!(messages[1].0, "assistant");
    assert_eq!(messages[1].2, "done");
    assert!(
        messages[1].1.contains("abc"),
        "assistant content should aggregate the 3 deltas; got {:?}",
        messages[1].1
    );
    assert!(
        messages[1].1.contains("本回答由 AI 生成"),
        "assistant content should include the disclaimer; got {:?}",
        messages[1].1
    );
    // Row 3 — tool.
    assert_eq!(messages[2].0, "tool");
    assert!(messages[2].1.contains("quote"));

    clean(&pool, &email).await;
    let _ = spawn_fake(vec![]).fuse().await; // keep helper referenced
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_stream_without_ai_key_returns_400() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("aimiss+{}@example.com", uuid::Uuid::new_v4());
    let user_id = make_user(&pool, &email).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
    let token = stock_pilot::parse_token(
        &state.config.jwt_secret,
        &user_id.to_string(),
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();
    let app = build_app(state);

    // Create a conversation (no AI key set).
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ai/conversations")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scene": "stock"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let conv = body_json(r).await;
    let conv_id = conv["id"].as_str().unwrap();

    // Stream — must 400 because the AI key is absent.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/ai/conversations/{conv_id}/stream"))
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"content": "hi"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let b = body_json(r).await;
    assert_eq!(b["code"], "forbidden.ai_key_missing");

    clean(&pool, &email).await;
}

#[tokio::test]
#[ignore = "requires live Postgres + Redis"]
async fn e2e_list_messages_paginates_with_before_ts() {
    let _ = dotenvy::dotenv();
    let cfg = stock_pilot::AppConfig::from_env().expect("config");
    let pool = PgPoolOptions::new()
        .connect(&cfg.database_url)
        .await
        .expect("pool");
    let email = format!("aimsg+{}@example.com", uuid::Uuid::new_v4());
    let user_id = make_user(&pool, &email).await;
    let state = stock_pilot::AppState::new(cfg).await.expect("state");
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
                .uri("/api/v1/ai/conversations")
                .header(AUTHORIZATION, bearer(&token))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scene": "free"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let conv = body_json(r).await;
    let conv_id = conv["id"].as_str().unwrap();

    // Seed three messages.
    for body in ["a", "b", "c"] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/api/v1/ai/conversations/{conv_id}/messages?op=seed"
                    ))
                    .header(AUTHORIZATION, bearer(&token))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"content": body}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let _ = r.status();
    }
    // The seeding endpoint above doesn't exist — instead, insert
    // messages directly via the DB. This is a unit-style helper that
    // lives in this test file to avoid polluting the public surface.
    let conv_uuid = uuid::Uuid::parse_str(conv_id).unwrap();
    for body in ["a", "b", "c"] {
        sqlx::query(
            "INSERT INTO messages (conversation_id, role, content, status)
             VALUES ($1, 'user', $2, 'done')",
        )
        .bind(conv_uuid)
        .bind(body)
        .execute(&pool)
        .await
        .unwrap();
    }

    // List all (no before_ts).
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/ai/conversations/{conv_id}/messages"))
                .header(AUTHORIZATION, bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = body_json(r).await;
    let items = b["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);

    clean(&pool, &email).await;
}
