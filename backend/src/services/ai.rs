//! AI conversation + streaming service — Issue #12 (SPEC §4.9, §5.6, §7.4).
//!
//! Responsibilities:
//!   1. Conversation CRUD (`POST / GET / PATCH / DELETE`) — owner-scoped
//!      per SPEC §7.1.
//!   2. Message history (`GET /conversations/:id/messages?before_ts=`) —
//!      cursor pagination on `created_at`.
//!   3. Streaming response (`POST /conversations/:id/stream`) —
//!      persists user + assistant rows, fans the LLM provider's
//!      `mpsc::Receiver<StreamEvent>` into the HTTP response as SSE.
//!   4. Cancel (`POST /conversations/:id/stream/stop`) — flips a
//!      `CancellationToken` registered in `AppState.ai_streams`; the
//!      streaming task observes the cancellation and the assistant
//!      row is marked `status='error'` with partial content preserved.
//!   5. Rate limit (SPEC §7.4): 20 stream-starts / hour / user +
//!      100 / day / user. The middleware covers generic 60/min/user;
//!      this layer adds the per-endpoint AI-specific budget.
//!
//! The disclaimer "本回答由 AI 生成，仅供参考，不构成投资建议。" is
//! appended to every assistant row per SPEC §5.8.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use crate::adapters::llm::{
    ChatMessage, ChatOptions, ChatRole, LlmProvider, StreamEvent, ToolCallRef, Usage,
};
use crate::crypto;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// Fixed disclaimer shown at the bottom of every assistant bubble.
///
/// The web client renders it as its own element (AC §7), so it is NOT
/// appended to the persisted message content — doing that showed the
/// disclaimer twice, once inline in the text and once as the styled
/// footer.
pub const DISCLAIMER: &str = "本回答由 AI 生成，仅供参考，不构成投资建议。";

/// How many messages to send to the LLM as context (SPEC §4.9).
const HISTORY_LIMIT: i64 = 20;

/// Per-user stream-start rate-limit (SPEC §7.4).
const STREAM_HOUR_LIMIT: u32 = 20;
const STREAM_DAY_LIMIT: u32 = 100;

// ============================================================================
// Public types
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scene {
    Market,
    Stock,
    Industry,
    Free,
}

impl Scene {
    fn as_str(&self) -> &'static str {
        match self {
            Scene::Market => "market",
            Scene::Stock => "stock",
            Scene::Industry => "industry",
            Scene::Free => "free",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "market" => Some(Scene::Market),
            "stock" => Some(Scene::Stock),
            "industry" => Some(Scene::Industry),
            "free" => Some(Scene::Free),
            _ => None,
        }
    }
    fn system_prompt(&self) -> &'static str {
        match self {
            Scene::Market => "你是股小二，一名 A 股投研助手。用户正在做大盘复盘。回答简洁，使用 Markdown 表格/列表辅助。",
            Scene::Stock => "你是股小二，一名 A 股投研助手。用户在做个股分析，结合基本面 + 技术面 + 资金面给出综合判断。",
            Scene::Industry => "你是股小二，一名 A 股投研助手。用户在做行业研究，重点是产业链、竞争格局、政策与估值。",
            Scene::Free => "你是股小二，一名 A 股投研助手。请尽量结合 A 股语境回答用户问题。",
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Conversation {
    pub id: Uuid,
    pub title: String,
    pub scene: String,
    pub stock_context: Vec<String>,
    pub starred: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Message {
    pub id: Uuid,
    pub conversation_id: Uuid,
    pub role: String,
    pub content: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// Body of `POST /ai/conversations`.
#[derive(Debug, Deserialize)]
pub struct CreateConversationInput {
    pub scene: Scene,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub stock_context: Vec<String>,
}

/// Body of `PATCH /ai/conversations/:id`.
#[derive(Debug, Deserialize, Default)]
pub struct PatchConversationInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub starred: Option<bool>,
    #[serde(default)]
    pub stock_context: Option<Vec<String>>,
}

/// Body of `POST /ai/conversations/:id/stream`.
#[derive(Debug, Deserialize)]
pub struct StreamInput {
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<StreamAttachmentInput>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StreamAttachmentInput {
    #[serde(rename = "type")]
    pub kind: String,
    pub code: String,
}

/// One outbound SSE event encoded as `name: <event>\ndata: <json>\n\n`.
#[derive(Debug, Clone, Serialize)]
pub struct SseEvent {
    pub name: &'static str,
    pub data: Value,
}

/// Load the per-user AI config (provider, base_url, model, decrypted
/// api_key). Returns `ForbiddenAiKeyMissing` if any required field is
/// absent — the streaming endpoint maps this to HTTP 400 (SPEC §4.9).
struct AiCreds {
    base_url: String,
    model: String,
    api_key: String,
    temperature: Option<f64>,
    max_tokens: Option<i32>,
    system_prompt: Option<String>,
}

async fn load_ai_creds(state: &AppState, user_id: Uuid) -> AppResult<AiCreds> {
    let row: Option<(Option<String>, Option<Vec<u8>>, Option<Vec<u8>>, Option<String>, Option<String>, Option<f64>, Option<i32>)> =
        sqlx::query_as(
            "SELECT ai_provider, ai_api_key_cipher, ai_api_key_iv, ai_base_url, ai_model, CAST(ai_temperature AS float8), ai_max_tokens
             FROM settings WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings lookup: {e}")))?;
    let Some((_provider, cipher, iv, base_url, model, temperature, max_tokens)) = row else {
        return Err(AppError::ForbiddenAiKeyMissing);
    };
    let (Some(cipher), Some(iv), Some(base_url), Some(model)) = (cipher, iv, base_url, model)
    else {
        return Err(AppError::ForbiddenAiKeyMissing);
    };

    let key = crypto::decode_master_key(&state.config.encryption_key_hex)?;
    if iv.len() != crypto::NONCE_LEN {
        return Err(AppError::Internal("ai key iv length mismatch".into()));
    }
    let mut iv_arr = [0u8; crypto::NONCE_LEN];
    iv_arr.copy_from_slice(&iv);
    let api_key = String::from_utf8(crypto::decrypt(&key, &iv_arr, &cipher)?)
        .map_err(|_| AppError::Internal("ai key plaintext not utf-8".into()))?;

    // Optional per-user system prompt — falls back to the scene
    // default in the prompt builder below.
    let system_prompt: Option<String> =
        sqlx::query_scalar("SELECT ai_system_prompt FROM settings WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("settings lookup: {e}")))?
            .flatten();

    Ok(AiCreds {
        base_url,
        model,
        api_key,
        temperature,
        max_tokens,
        system_prompt,
    })
}

// ============================================================================
// Conversation CRUD
// ============================================================================

pub async fn create_conversation(
    state: &AppState,
    user_id: Uuid,
    input: CreateConversationInput,
) -> AppResult<Conversation> {
    let title = input.title.unwrap_or_else(|| "新会话".to_string());
    if title.is_empty() || title.chars().count() > 100 {
        return Err(AppError::ValidationRequired);
    }
    let ctx = input.stock_context;
    for c in &ctx {
        if c.len() > 8 {
            return Err(AppError::ValidationRequired);
        }
    }
    let row: Conversation = sqlx::query_as(
        "INSERT INTO conversations (user_id, title, scene, stock_context)
         VALUES ($1, $2, $3, $4)
         RETURNING id, title, scene, stock_context, starred, created_at, updated_at",
    )
    .bind(user_id)
    .bind(&title)
    .bind(input.scene.as_str())
    .bind(&ctx)
    .fetch_one(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("conversation insert: {e}")))?;
    Ok(row)
}

pub async fn list_conversations(
    state: &AppState,
    user_id: Uuid,
    scene: Option<&str>,
    starred: Option<bool>,
) -> AppResult<Vec<Conversation>> {
    // SPEC §4.9: ordered by updated_at DESC. SPEC §4.9 also allows a
    // simple `WHERE user_id = $1` + optional scene/starred filters.
    let rows: Vec<Conversation> = sqlx::query_as(
        "SELECT id, title, scene, stock_context, starred, created_at, updated_at
         FROM conversations
         WHERE user_id = $1
           AND ($2::text IS NULL OR scene = $2)
           AND ($3::bool IS NULL OR starred = $3)
         ORDER BY updated_at DESC
         LIMIT 100",
    )
    .bind(user_id)
    .bind(scene)
    .bind(starred)
    .fetch_all(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("conversation list: {e}")))?;
    Ok(rows)
}

pub async fn get_conversation(
    state: &AppState,
    user_id: Uuid,
    id: Uuid,
) -> AppResult<Conversation> {
    let row: Option<Conversation> = sqlx::query_as(
        "SELECT id, title, scene, stock_context, starred, created_at, updated_at
         FROM conversations
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("conversation get: {e}")))?;
    row.ok_or(AppError::NotFoundConversation)
}

pub async fn patch_conversation(
    state: &AppState,
    user_id: Uuid,
    id: Uuid,
    input: PatchConversationInput,
) -> AppResult<Conversation> {
    let row: Option<Conversation> = sqlx::query_as(
        "UPDATE conversations SET
            title          = COALESCE($2, title),
            starred        = COALESCE($3, starred),
            stock_context  = COALESCE($4, stock_context)
         WHERE id = $1 AND user_id = $5
         RETURNING id, title, scene, stock_context, starred, created_at, updated_at",
    )
    .bind(id)
    .bind(&input.title)
    .bind(input.starred)
    .bind(&input.stock_context)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("conversation patch: {e}")))?;
    row.ok_or(AppError::ForbiddenNotOwner)
}

pub async fn delete_conversation(state: &AppState, user_id: Uuid, id: Uuid) -> AppResult<()> {
    let affected = sqlx::query("DELETE FROM conversations WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("conversation delete: {e}")))?
        .rows_affected();
    if affected == 0 {
        return Err(AppError::ForbiddenNotOwner);
    }
    Ok(())
}

// ============================================================================
// Message history (cursor pagination)
// ============================================================================

pub async fn list_messages(
    state: &AppState,
    user_id: Uuid,
    conversation_id: Uuid,
    before_ts: Option<DateTime<Utc>>,
    limit: Option<i64>,
) -> AppResult<Vec<Message>> {
    // Ownership check — the route layer treats `NotFoundConversation`
    // as 404, but we want to surface it consistently across the two
    // not-found cases (id doesn't exist OR belongs to another user).
    let conv = get_conversation(state, user_id, conversation_id).await?;
    let lim = limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<Message> = sqlx::query_as(
        "SELECT id, conversation_id, role, content, status, created_at
         FROM messages
         WHERE conversation_id = $1
           AND ($2::timestamptz IS NULL OR created_at < $2)
         ORDER BY created_at DESC
         LIMIT $3",
    )
    .bind(conv.id)
    .bind(before_ts)
    .bind(lim)
    .fetch_all(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("message list: {e}")))?;
    Ok(rows)
}

// ============================================================================
// Rate limiting (SPEC §7.4 — 20/hour + 100/day per user)
// ============================================================================

async fn check_stream_rate_limit(state: &AppState, user_id: Uuid) -> AppResult<()> {
    let Some(mut conn) = state.redis.clone() else {
        return Ok(()); // fail-open
    };
    let key_h = format!("rl:ai:stream:user:{user_id}:hour");
    let key_d = format!("rl:ai:stream:user:{user_id}:day");

    // Hour bucket.
    let h_count: i64 = match conn.incr(&key_h, 1).await {
        Ok(n) => n,
        Err(_) => return Ok(()),
    };
    if h_count == 1 {
        let _: redis::RedisResult<()> = conn.expire(&key_h, 3600).await;
    }
    if h_count > STREAM_HOUR_LIMIT as i64 {
        return Err(AppError::RateLimitExceeded);
    }

    // Day bucket.
    let d_count: i64 = match conn.incr(&key_d, 1).await {
        Ok(n) => n,
        Err(_) => return Ok(()),
    };
    if d_count == 1 {
        let _: redis::RedisResult<()> = conn.expire(&key_d, 86_400).await;
    }
    if d_count > STREAM_DAY_LIMIT as i64 {
        return Err(AppError::RateLimitExceeded);
    }
    Ok(())
}

// ============================================================================
// Streaming
// ============================================================================

/// One SSE frame written to the wire.
#[derive(Debug, Serialize)]
pub struct SseFrame<'a> {
    pub event: &'a str,
    pub data: Value,
}

/// Build the LLM prompt: scene system prompt + recent HISTORY_LIMIT
/// messages (oldest → newest) + the new user turn.
async fn build_messages(
    state: &AppState,
    user_id: Uuid,
    conv_id: Uuid,
    scene: Scene,
    user_content: &str,
    attachments: &[StreamAttachmentInput],
    override_system: Option<&str>,
) -> AppResult<Vec<ChatMessage>> {
    let mut msgs = Vec::new();
    let sys = override_system.unwrap_or_else(|| scene.system_prompt());
    msgs.push(ChatMessage {
        role: ChatRole::System,
        content: sys.to_string(),
        tool_call_id: None,
    });

    // Recent history.
    let history: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM messages
         WHERE conversation_id = $1
         ORDER BY created_at DESC LIMIT $2",
    )
    .bind(conv_id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("history load: {e}")))?;
    // Reverse so oldest → newest.
    for (role, content) in history.into_iter().rev() {
        let r = match role.as_str() {
            "user" => ChatRole::User,
            "assistant" => ChatRole::Assistant,
            "tool" => ChatRole::Tool,
            _ => ChatRole::User,
        };
        msgs.push(ChatMessage {
            role: r,
            content,
            tool_call_id: None,
        });
    }
    let _ = user_id; // reserved for future per-user context enrichment

    // Attachments: format as a header on the user message.
    let mut content = user_content.to_string();
    if !attachments.is_empty() {
        let codes: Vec<String> = attachments
            .iter()
            .filter(|a| a.kind == "stock")
            .map(|a| a.code.clone())
            .collect();
        if !codes.is_empty() {
            content = format!("[附件：{}]\n{}", codes.join(", "), content);
        }
    }
    msgs.push(ChatMessage {
        role: ChatRole::User,
        content,
        tool_call_id: None,
    });
    Ok(msgs)
}

/// Persist a user message, create the assistant row in `pending`
/// status, then spawn the streaming task that copies `StreamEvent`s
/// from the LLM provider into the SSE response. The route handler
/// converts the mpsc receiver into an axum `Body::from_stream`.
pub async fn begin_stream(
    state: Arc<AppState>,
    user_id: Uuid,
    conversation_id: Uuid,
    input: StreamInput,
) -> AppResult<mpsc::Receiver<SseFrame<'static>>> {
    // 1) Ownership + scene lookup.
    let conv = get_conversation(&state, user_id, conversation_id).await?;
    let scene = Scene::parse(&conv.scene)
        .ok_or_else(|| AppError::Internal(format!("invalid scene: {}", conv.scene)))?;

    // 2) Validate inputs.
    let content = input.content.trim().to_string();
    if content.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    if content.len() > 8000 {
        return Err(AppError::ValidationOutOfRange);
    }
    if input.attachments.len() > 5 {
        return Err(AppError::ValidationOutOfRange);
    }

    // 3) Per-endpoint rate limit (SPEC §7.4).
    check_stream_rate_limit(&state, user_id).await?;

    // 4) Credentials — 400 forbidden.ai_key_missing if absent.
    let creds = load_ai_creds(&state, user_id).await?;

    // 5) Persist the user row.
    sqlx::query(
        "INSERT INTO messages (conversation_id, role, content, status)
         VALUES ($1, 'user', $2, 'done')",
    )
    .bind(conversation_id)
    .bind(&content)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("user message insert: {e}")))?;

    // 6) Create the assistant row (status='streaming').
    let assistant_id: Uuid = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, role, content, status)
         VALUES ($1, 'assistant', '', 'streaming')
         RETURNING id",
    )
    .bind(conversation_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("assistant message insert: {e}")))?;

    // 7) Bump conversation.updated_at so the list orders correctly.
    sqlx::query("UPDATE conversations SET updated_at = now() WHERE id = $1")
        .bind(conversation_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("conversation touch: {e}")))?;

    // 8) Register a cancellation token so /stream/stop can flip it.
    let cancel = tokio_util::sync::CancellationToken::new();
    state
        .ai_streams
        .insert((user_id, conversation_id), cancel.clone());

    // 9) Build the prompt + start the LLM stream.
    let messages = build_messages(
        &state,
        user_id,
        conversation_id,
        scene,
        &content,
        &input.attachments,
        creds.system_prompt.as_deref(),
    )
    .await?;

    let options = ChatOptions {
        base_url: creds.base_url,
        model: creds.model,
        temperature: creds.temperature,
        max_tokens: creds.max_tokens,
        system_prompt: None, // already injected as first message
    };
    let provider = Arc::clone(&state.llm);
    let api_key = creds.api_key;

    let provider_rx = provider.chat_stream(&messages, &options, &api_key).await?;

    // 10) Spawn a task that consumes provider events, persists the
    //     assistant content, and emits SSE frames to the route layer.
    let (sse_tx, sse_rx) = mpsc::channel::<SseFrame<'static>>(32);
    let db = state.db.clone();
    let streams = Arc::clone(&state.ai_streams);
    let key = (user_id, conversation_id);
    let cancel_for_task = cancel.clone();

    tokio::spawn(async move {
        let mut content_acc = String::new();
        let mut total_tokens: u32 = 0;
        let mut last_usage: Option<Usage> = None;
        let mut last_event_was_error = false;

        // message.start — emit immediately so the FE can render the
        // assistant bubble skeleton.
        let _ = sse_tx
            .send(SseFrame {
                event: "message.start",
                data: json!({ "messageId": assistant_id }),
            })
            .await;

        let mut rx = provider_rx;
        loop {
            tokio::select! {
                biased;
                _ = cancel_for_task.cancelled() => {
                    // Mark the row as errored with the partial content.
                    let _ = sqlx::query(
                        "UPDATE messages SET content = $2, status = 'error'
                         WHERE id = $1",
                    )
                    .bind(assistant_id)
                    .bind(&content_acc)
                    .execute(&db)
                    .await;
                    let _ = sse_tx.send(SseFrame {
                        event: "error",
                        data: json!({
                            "code": "client.cancelled",
                            "message": "stream cancelled by user",
                        }),
                    }).await;
                    break;
                }
                maybe = rx.recv() => {
                    let Some(ev) = maybe else { break };
                    match ev {
                        StreamEvent::Token(t) => {
                            content_acc.push_str(&t);
                            let _ = sse_tx.send(SseFrame {
                                event: "message.delta",
                                data: json!({ "content": t }),
                            }).await;
                        }
                        StreamEvent::ToolCall(tc) => {
                            persist_tool_row(&db, conversation_id, &tc).await;
                            let _ = sse_tx.send(SseFrame {
                                event: "message.tool",
                                data: serde_json::to_value(&tc).unwrap_or(Value::Null),
                            }).await;
                        }
                        StreamEvent::Done(u) => {
                            total_tokens = u.total_tokens;
                            last_usage = Some(u);
                        }
                        StreamEvent::Error(err) => {
                            let _ = sse_tx.send(SseFrame {
                                event: "error",
                                data: json!({
                                    "code": err.code(),
                                    "message": err.to_string(),
                                }),
                            }).await;
                            last_event_was_error = true;
                        }
                    }
                }
            }
        }

        // Final state — unless the caller already cancelled, mark done.
        let final_status = if last_event_was_error {
            "error"
        } else if cancel_for_task.is_cancelled() {
            "error"
        } else {
            "done"
        };
        let _ = sqlx::query(
            "UPDATE messages SET content = $2, status = $3
             WHERE id = $1",
        )
        .bind(assistant_id)
        .bind(&content_acc)
        .bind(final_status)
        .execute(&db)
        .await;

        // The disclaimer is rendered by the client (AC §7) — the stored
        // content stays the model's own answer.

        if !last_event_was_error && !cancel_for_task.is_cancelled() {
            let _ = sse_tx
                .send(SseFrame {
                    event: "message.done",
                    data: json!({
                        "messageId": assistant_id,
                        "totalTokens": total_tokens,
                    }),
                })
                .await;
        }
        let _ = sse_tx
            .send(SseFrame {
                event: "done",
                data: json!({}),
            })
            .await;

        // Drop the cancellation token entry.
        streams.remove(&key);
    });

    Ok(sse_rx)
}

async fn persist_tool_row(db: &PgPool, conversation_id: Uuid, tc: &ToolCallRef) {
    let payload = serde_json::to_string(tc).unwrap_or_default();
    let _ = sqlx::query(
        "INSERT INTO messages (conversation_id, role, content, status, \"references\")
         VALUES ($1, 'tool', $2, 'done', $3::jsonb)",
    )
    .bind(conversation_id)
    .bind(format!("{} {}", tc.name, tc.arguments))
    .bind(format!("[{}]", payload))
    .execute(db)
    .await;
}

/// Cancel an in-flight stream for the caller. Returns Ok even when no
/// stream is currently running (idempotent).
pub async fn stop_stream(state: &AppState, user_id: Uuid, conversation_id: Uuid) -> AppResult<()> {
    let key = (user_id, conversation_id);
    if let Some(entry) = state.ai_streams.get(&key) {
        entry.value().cancel();
    }
    Ok(())
}

/// Convert the SSE frame receiver into an axum body stream of
/// `Bytes` (each frame serialised as `event: <name>\ndata: <json>\n\n`).
pub fn sse_body_stream(
    rx: mpsc::Receiver<SseFrame<'static>>,
) -> impl tokio_stream::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + 'static {
    let inner = ReceiverStream::new(rx);
    async_stream::stream! {
        futures::pin_mut!(inner);
        use futures::StreamExt;
        while let Some(frame) = inner.next().await {
            let data = serde_json::to_string(&frame.data).unwrap_or_else(|_| "{}".to_string());
            let bytes = format!("event: {}\ndata: {}\n\n", frame.event, data);
            yield Ok(bytes::Bytes::from(bytes));
        }
    }
}

// ============================================================================
// Tests — pure helpers
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_round_trip() {
        for s in [Scene::Market, Scene::Stock, Scene::Industry, Scene::Free] {
            assert_eq!(Scene::parse(s.as_str()), Some(s));
        }
        assert!(Scene::parse("nope").is_none());
    }

    #[test]
    fn disclaimer_constant_matches_spec() {
        assert_eq!(DISCLAIMER, "本回答由 AI 生成，仅供参考，不构成投资建议。");
    }

    #[test]
    fn sse_frame_serialises_event_then_data() {
        let frame = SseFrame {
            event: "message.delta",
            data: json!({ "content": "你好" }),
        };
        let v = serde_json::to_value(&frame).unwrap();
        assert_eq!(v["event"], "message.delta");
        assert_eq!(v["data"]["content"], "你好");
    }
}
