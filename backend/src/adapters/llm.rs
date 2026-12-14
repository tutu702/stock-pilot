//! LLM adapter — Issue #11 (SPEC §4.9, §6.2).
//!
//! Provider-agnostic `LlmProvider` trait backed by a concrete
//! `OpenAiCompatProvider` that talks to any OpenAI-compatible chat
//! completions endpoint (OpenAI, Azure, DeepSeek, vLLM, …).
//!
//! Design points (Issue #11 AC):
//!
//!   1. `chat_stream` returns a `tokio::sync::mpsc::Receiver<StreamEvent>`
//!      so callers cancel by DROPPING the receiver. The provider
//!      spawns a task that owns the upstream HTTP request and an
//!      `AbortHandle`; when the receiver drops, the task receives a
//!      `SendError` on the next push and aborts the request.
//!
//!   2. Retries (SPEC §6.2): two attempts total with 1s → 4s backoff
//!      between them, applied ONLY to pre-stream failures (HTTP
//!      connect, DNS, 5xx before any byte). Once the first token has
//!      been emitted to the receiver, retries are not possible — the
//!      stream propagates errors and closes.
//!
//!   3. Error mapping (SPEC §4.2): 60s idle → 504 `upstream.llm_timeout`,
//!      429 → 429 `upstream.llm_rate_limit`, other → 502 `upstream.llm_error`.
//!
//!   4. API keys: the trait takes `&str`, never `String`; nothing is
//!      stored on the provider. Tracing explicitly redacts the key —
//!      only `api_key.len()` and the first 4 chars (`sk-…XXXX`) ever
//!      hit the log.
//!
//!   5. Feature selection: when `LLM_PROVIDER=openai_compat` (the only
//!      supported provider today) the `OpenAiCompatProvider` is wired
//!      into `AppState`. A future Anthropic / Gemini provider would
//!      add a new struct + factory branch.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::{AppError, AppResult};

// ============================================================================
// Public types — messages, options, events, usage, tool calls
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Tool-call id, only populated for `role = Tool`.
    pub tool_call_id: Option<String>,
    /// Tool calls the assistant requested in this turn. Only populated for
    /// `role = Assistant` — the field must be echoed back verbatim in the
    /// next request so the provider can match the `role: Tool` replies to
    /// the calls that produced them.
    pub tool_calls: Option<Vec<ToolCallRef>>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatOptions {
    /// OpenAI-compatible base URL, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    pub model: String,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    /// Optional system prompt — prepended as a `{role:"system"}` message
    /// if present (the LLM endpoint itself doesn't accept a top-level
    /// `system` field).
    pub system_prompt: Option<String>,
    /// The tool catalogue offered to the model. `None` (or an empty list)
    /// keeps the request a plain chat completion — the model then cannot
    /// request any tool call.
    pub tools: Option<Vec<ToolSchema>>,
}

/// One function the model may call. Serialised into the OpenAI `tools`
/// array as a `function` entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    /// JSON Schema of the argument object.
    pub parameters: Value,
}

/// One event the consumer receives. The channel closes after `Done`
/// or `Error` (whichever fires first).
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// A new token from the assistant. Carries the *incremental*
    /// content — the consumer concatenates across events.
    Token(String),
    /// A tool-call requested by the model. Future-facing; OpenAI's
    /// `tools` plumbing isn't wired through to the route layer yet
    /// (Issue #12 owns the conversation service that surfaces these).
    ToolCall(ToolCallRef),
    /// Stream completed successfully. Always the last event on the
    /// happy path.
    Done(Usage),
    /// Stream errored. Always the last event on the failure path.
    Error(AppError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRef {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

/// Channel buffer size — small enough that a fast LLM doesn't fill
/// RAM, large enough that micro-bursts don't block the producer.
const CHANNEL_BUFFER: usize = 32;

/// Idle timeout — applied to the entire response body read, not per
/// chunk. 60s matches SPEC §4.2 `upstream.llm_timeout` contract.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Connect / DNS timeout for the chat-completions POST.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the upstream may take to send the **response headers**.
///
/// ★ `reqwest`'s connect timeout only covers the TCP/TLS handshake — a
///   server that **accepts** the connection and then says nothing hangs
///   `client.execute()` **forever** (there is no global request timeout
///   on the client, by design: the stream may legitimately run long).
///   That hang is what made 「AI 生成」 sit at *生成中…* with no answer.
///
/// ★ The **stream** keeps its own per-chunk idle timeout
///   (`STREAM_IDLE_TIMEOUT`) —— this one only covers「连响应头都没给」.
const RESPONSE_HEADERS_TIMEOUT: Duration = Duration::from_secs(30);

/// Pre-stream retry policy (SPEC §6.2).
const MAX_ATTEMPTS: u32 = 2;
const RETRY_BACKOFF: &[Duration] = &[Duration::from_secs(1), Duration::from_secs(4)];

// ============================================================================
// Trait
// ============================================================================

/// Provider abstraction. Implementations return an mpsc receiver so
/// callers can cancel by dropping it (single-flight cancel).
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Start streaming a chat completion. Returns the consumer end of
    /// an mpsc channel; events arrive in order. Drop the receiver to
    /// cancel the upstream HTTP request.
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        options: &ChatOptions,
        api_key: &str,
    ) -> AppResult<mpsc::Receiver<StreamEvent>>;
}

// ============================================================================
// OpenAI-compatible provider
// ============================================================================

/// Concrete provider for any OpenAI-compatible `/chat/completions`
/// endpoint (OpenAI, Azure OpenAI, DeepSeek, vLLM, etc.).
///
/// Holds a `reqwest::Client` for connection pooling. Does NOT hold
/// the API key — that's passed per call.
#[derive(Clone)]
pub struct OpenAiCompatProvider {
    client: reqwest::Client,
}

impl OpenAiCompatProvider {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // No global request timeout — the stream's idle timeout is
            // enforced per-chunk by `STREAM_IDLE_TIMEOUT` below.
            .build()
            .expect("reqwest client must build");
        Self { client }
    }
}

impl Default for OpenAiCompatProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        options: &ChatOptions,
        api_key: &str,
    ) -> AppResult<mpsc::Receiver<StreamEvent>> {
        let (tx, rx) = mpsc::channel::<StreamEvent>(CHANNEL_BUFFER);

        // 1) Build the request body — JSON object expected by the
        //    OpenAI schema.
        let body = build_request_body(messages, options);

        // 2) URL — strip trailing slash so `…/v1` + `/chat/completions`
        //    doesn't double up.
        let url = format!(
            "{}/chat/completions",
            options.base_url.trim_end_matches('/')
        );

        // 3) Clone the borrowed API key into an owned String so the
        //    spawned task satisfies the `'static` requirement. The
        //    provider itself NEVER stores the key — it lives only in
        //    this call's task, and is dropped when the task returns.
        //    AC §5 (no key in logs) is honoured by `redact_api_key`.
        let api_key_owned = api_key.to_owned();
        let api_key_for_log = redact_api_key(&api_key_owned);

        // 4) Spawn the streaming task. Pre-stream failures (DNS, 4xx/5xx)
        //    are retried with the SPEC §6.2 backoff. Once any byte has
        //    arrived, errors propagate directly.
        let client = self.client.clone();
        let url_for_task = url.clone();
        let body_for_task = body.clone();
        let tx_for_task = tx.clone();
        tokio::spawn(async move {
            tracing::debug!(
                url = %url_for_task,
                model = %body_for_task["model"],
                api_key = %api_key_for_log,
                "llm: starting chat_stream"
            );
            let mut attempt: u32 = 0;
            loop {
                attempt += 1;
                match stream_once(
                    &client,
                    &url_for_task,
                    &body_for_task,
                    &api_key_owned,
                    &tx_for_task,
                )
                .await
                {
                    StreamOutcome::Done => return,
                    StreamOutcome::HttpErr(err) if attempt < MAX_ATTEMPTS => {
                        let backoff = RETRY_BACKOFF
                            .get((attempt - 1) as usize)
                            .copied()
                            .unwrap_or(Duration::from_secs(4));
                        tracing::warn!(
                            attempt,
                            backoff_ms = backoff.as_millis() as u64,
                            error = %err,
                            "llm pre-stream error, retrying"
                        );
                        tokio::time::sleep(backoff).await;
                        continue;
                    }
                    StreamOutcome::HttpErr(err) => {
                        let _ = tx_for_task.send(StreamEvent::Error(err)).await;
                        return;
                    }
                }
            }
        });

        Ok(rx)
    }
}

/// Mask the API key for tracing: keep the first 4 chars + length, drop
/// the rest. Never log the full key (SPEC §7.3 data protection).
fn redact_api_key(key: &str) -> String {
    let prefix: String = key.chars().take(4).collect();
    format!("{prefix}…(len={})", key.len())
}

/// Internal result of a single `stream_once` attempt.
enum StreamOutcome {
    /// Stream completed (or errored post-stream — emitted to the
    /// channel already).
    Done,
    /// Stream failed before any byte — eligible for retry.
    HttpErr(AppError),
}

/// Run one attempt of the chat-completions stream. Streams events
/// into `tx`; if the receiver is dropped (cancel), `tx.send` errors
/// and we abort the request.
async fn stream_once(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    api_key: &str,
    tx: &mpsc::Sender<StreamEvent>,
) -> StreamOutcome {
    // Build the request. We hold an AbortHandle so the post-stream
    // task can cancel the underlying connection if the receiver drops.
    let req = match client
        .post(url)
        .bearer_auth(api_key)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .json(body)
        .build()
    {
        Ok(r) => r,
        Err(_) => return StreamOutcome::HttpErr(AppError::UpstreamLlmError),
    };

    // Issue the request.
    //
    // ★ The **headers** phase is bounded (`RESPONSE_HEADERS_TIMEOUT`):
    //   an upstream that accepts the connection and then goes quiet used
    //   to hang this call forever — the request never settled, so the UI
    //   sat at「生成中…」with no error. The connect timeout does not
    //   cover this (the connection is already up), and the client has no
    //   global timeout on purpose (the stream may run long).
    let resp = match tokio::time::timeout(
        RESPONSE_HEADERS_TIMEOUT,
        client.execute(req.try_clone().unwrap()),
    )
    .await
    {
        Ok(Ok(r)) => r,
        // ★ No headers in time ⇒ the upstream is not answering ⇒ 504.
        Ok(Err(e)) if e.is_timeout() || e.is_connect() => {
            return StreamOutcome::HttpErr(AppError::UpstreamLlmError);
        }
        Ok(Err(_)) => return StreamOutcome::HttpErr(AppError::UpstreamLlmError),
        Err(_) => return StreamOutcome::HttpErr(AppError::UpstreamLlmTimeout),
    };

    // Map HTTP status to AppError BEFORE we start streaming bytes.
    let status = resp.status();
    if !status.is_success() {
        let code = match status.as_u16() {
            429 => AppError::UpstreamLlmRateLimit,
            504 | 524 => AppError::UpstreamLlmTimeout,
            _ => AppError::UpstreamLlmError,
        };
        return StreamOutcome::HttpErr(code);
    }

    // Stream the SSE body chunk-by-chunk. We treat the whole body read
    // as idle-timed; the upstream sends heartbeat comments every 15s
    // in practice, so the idle timer only fires on a real hang.
    let mut stream = resp.bytes_stream();
    let mut buffer = String::new();
    // Tool calls arrive as fragments and are only complete at the end of
    // the round — they are accumulated here and emitted once the stream
    // closes.
    let mut calls = ToolCallAccumulator::default();

    loop {
        // Per-chunk idle timeout.
        let chunk = match tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()).await {
            Ok(Some(Ok(bytes))) => bytes,
            Ok(Some(Err(_))) => {
                let _ = tx
                    .send(StreamEvent::Error(AppError::UpstreamLlmError))
                    .await;
                return StreamOutcome::Done;
            }
            Ok(None) => break, // upstream closed cleanly
            Err(_) => {
                // Idle timeout — send the SPEC-mapped error and close.
                let _ = tx
                    .send(StreamEvent::Error(AppError::UpstreamLlmTimeout))
                    .await;
                return StreamOutcome::Done;
            }
        };

        buffer.push_str(&String::from_utf8_lossy(&chunk));

        // Frames are separated by a blank line (`\n\n`); CRLF is also
        // accepted for servers that don't normalise.
        while let Some(frame) = take_frame(&mut buffer) {
            if let Some(event) = parse_sse_frame(&frame) {
                match handle_sse_event(event, tx, &mut calls).await {
                    FrameOutcome::Continue => {}
                    FrameOutcome::Closed => return StreamOutcome::Done,
                    FrameOutcome::Errored => return StreamOutcome::Done,
                }
            }
        }
    }

    // Drain any trailing frame without a final blank line (spec allows).
    if !buffer.trim().is_empty() {
        if let Some(event) = parse_sse_frame(buffer.trim_end_matches('\n').trim_end_matches('\r')) {
            let _ = handle_sse_event(event, tx, &mut calls).await;
        }
    }

    // The stream closed without a usage chunk — flush whatever tool calls
    // were accumulated so the consumer still sees them.
    for call in calls.take() {
        if tx.send(StreamEvent::ToolCall(call)).await.is_err() {
            return StreamOutcome::Done;
        }
    }

    StreamOutcome::Done
}

/// `Continue` = keep streaming, `Closed` = model finished cleanly,
/// `Errored` = model surfaced an error event (already pushed).
async fn handle_sse_event(
    event: ParsedSseEvent,
    tx: &mpsc::Sender<StreamEvent>,
    calls: &mut ToolCallAccumulator,
) -> FrameOutcome {
    match event {
        ParsedSseEvent::Chunk {
            content,
            tool_calls,
            usage,
        } => {
            if let Some(text) = content {
                if tx.send(StreamEvent::Token(text)).await.is_err() {
                    // Receiver dropped — cancel.
                    return FrameOutcome::Closed;
                }
            }
            // Tool calls arrive as fragments — accumulate them and emit the
            // completed calls once the round ends (see `stream_once`).
            for tc in &tool_calls {
                calls.merge(tc);
            }
            if let Some(u) = usage {
                // The finished tool calls must reach the consumer BEFORE
                // the round is closed — the caller replies to them with
                // `role: Tool` messages.
                for call in calls.take() {
                    if tx.send(StreamEvent::ToolCall(call)).await.is_err() {
                        return FrameOutcome::Closed;
                    }
                }
                if tx.send(StreamEvent::Done(u)).await.is_err() {
                    return FrameOutcome::Closed;
                }
                return FrameOutcome::Closed;
            }
            FrameOutcome::Continue
        }
        ParsedSseEvent::Done => {
            // `[DONE]` sentinel — close gracefully. The route layer
            // synthesises a `Done(usage)` if needed from upstream.
            FrameOutcome::Closed
        }
        ParsedSseEvent::Error { code, message } => {
            let err = map_error_code(&code, &message);
            let _ = tx.send(StreamEvent::Error(err)).await;
            FrameOutcome::Errored
        }
        ParsedSseEvent::Heartbeat => FrameOutcome::Continue,
    }
}

// ============================================================================
// SSE frame parser (private — providers only consume `StreamEvent`)
// ============================================================================

#[derive(Debug)]
enum ParsedSseEvent {
    Chunk {
        content: Option<String>,
        tool_calls: Vec<RawToolCall>,
        usage: Option<Usage>,
    },
    Done,
    Error {
        code: String,
        message: String,
    },
    Heartbeat,
}

#[derive(Debug)]
struct RawToolCall {
    /// Position in the assistant message's `tool_calls` array.
    index: usize,
    id: String,
    name: String,
    /// Raw (still fragmentary) JSON text of the arguments.
    arguments: String,
}

/// One tool call accumulated across the streaming fragments.
#[derive(Debug, Default)]
struct AccumToolCall {
    /// Position in the assistant message's `tool_calls` array.
    index: usize,
    id: String,
    name: String,
    arguments: String,
}

/// The tool calls of the current round, accumulated across fragments.
#[derive(Debug, Default)]
struct ToolCallAccumulator {
    calls: Vec<AccumToolCall>,
}

impl ToolCallAccumulator {
    /// Merge one streaming fragment into the accumulator.
    ///
    /// Two quirks of the OpenAI-compatible ecosystem are handled here:
    ///   * a gateway may send the *whole* call in one frame (arguments are
    ///     already complete) instead of splitting them into fragments;
    ///   * some gateways (Gemini-compatible) re-send parallel calls with
    ///     the same `index` but a different `id` — that is a NEW call, not
    ///     a continuation of the previous one. Merging them would splice
    ///     two calls into one malformed name/arguments pair.
    fn merge(&mut self, fragment: &RawToolCall) {
        let same_index = self.calls.iter().position(|c| c.index == fragment.index);
        match same_index {
            Some(pos)
                if !fragment.id.is_empty()
                    && !self.calls[pos].id.is_empty()
                    && self.calls[pos].id != fragment.id =>
            {
                // Same index, different id → a brand-new parallel call.
                self.calls.push(AccumToolCall {
                    index: fragment.index,
                    id: fragment.id.clone(),
                    name: fragment.name.clone(),
                    arguments: fragment.arguments.clone(),
                });
            }
            Some(pos) => {
                let slot = &mut self.calls[pos];
                if !fragment.id.is_empty() {
                    slot.id = fragment.id.clone();
                }
                if !fragment.name.is_empty() {
                    slot.name.push_str(&fragment.name);
                }
                slot.arguments.push_str(&fragment.arguments);
            }
            None => self.calls.push(AccumToolCall {
                index: fragment.index,
                id: fragment.id.clone(),
                name: fragment.name.clone(),
                arguments: fragment.arguments.clone(),
            }),
        }
    }

    /// Drain the accumulated calls into their wire representation.
    ///
    /// A call without an id gets a synthetic one — some gateways omit it,
    /// and the `role: Tool` reply must reference *some* id.
    fn take(&mut self) -> Vec<ToolCallRef> {
        let calls = std::mem::take(&mut self.calls);
        calls
            .into_iter()
            .enumerate()
            .map(|(n, c)| {
                let arguments: Value = serde_json::from_str(&c.arguments)
                    .unwrap_or_else(|_| Value::Object(Default::default()));
                ToolCallRef {
                    id: if c.id.is_empty() {
                        format!("call_{n}")
                    } else {
                        c.id
                    },
                    name: c.name,
                    arguments,
                }
            })
            .collect()
    }
}

/// Locate the next frame separator in `s`.
///
/// Returns the byte index where the frame ends and the length of the
/// separator itself (`\n\n` or `\r\n\r\n`). The caller must consume both
/// — leaving the separator in the buffer makes the next lookup match at
/// index 0 with an empty frame, and the parse loop spins forever.
fn find_blank_line(s: &str) -> Option<(usize, usize)> {
    if let Some(idx) = s.find("\n\n") {
        return Some((idx, 2));
    }
    s.find("\r\n\r\n").map(|idx| (idx, 4))
}

/// Pull the next complete SSE frame out of `buffer`.
///
/// Returns `None` while the buffer holds only a partial frame. The
/// separator is consumed together with the frame — otherwise the next
/// call would match the same separator at index 0, return an empty
/// frame, and spin forever without consuming any input.
fn take_frame(buffer: &mut String) -> Option<String> {
    let (idx, sep_len) = find_blank_line(buffer)?;
    let raw: String = buffer.drain(..idx).collect();
    let _: String = buffer.drain(..sep_len).collect();
    Some(
        raw.trim_end_matches('\n')
            .trim_end_matches('\r')
            .to_string(),
    )
}

fn parse_sse_frame(frame: &str) -> Option<ParsedSseEvent> {
    let mut data_lines: Vec<&str> = vec![];

    for line in frame.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        // Comment — discard.
        if line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.find(':') {
            Some(idx) => {
                let v = line[idx + 1..].trim_start();
                (&line[..idx], v)
            }
            None => (line, ""),
        };
        // Only the `data` field carries the payload; the `event` name is
        // informational (OpenAI always uses `message`).
        if field == "data" {
            data_lines.push(value);
        }
    }

    if data_lines.is_empty() {
        return Some(ParsedSseEvent::Heartbeat);
    }
    let joined = data_lines.join("\n");
    if joined.trim() == "[DONE]" {
        return Some(ParsedSseEvent::Done);
    }

    let v: Value = match serde_json::from_str(&joined) {
        Ok(v) => v,
        Err(_) => {
            return Some(ParsedSseEvent::Error {
                code: "upstream.llm_error".into(),
                message: format!("malformed SSE payload: {joined}"),
            });
        }
    };

    // OpenAI error envelope: { "error": { "code": ..., "message": ... } }
    if let Some(err_obj) = v.get("error") {
        let code = err_obj
            .get("code")
            .and_then(|x| x.as_str())
            .unwrap_or("upstream.llm_error")
            .to_string();
        let message = err_obj
            .get("message")
            .and_then(|x| x.as_str())
            .unwrap_or("LLM error")
            .to_string();
        return Some(ParsedSseEvent::Error { code, message });
    }

    // OpenAI chunk: { "choices": [{"delta": {"content": "...", "tool_calls": [...]}, "finish_reason": ...}], "usage": {...} }
    let content = v
        .pointer("/choices/0/delta/content")
        .and_then(|x| x.as_str())
        .map(String::from);

    let tool_calls: Vec<RawToolCall> = v
        .pointer("/choices/0/delta/tool_calls")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|tc| RawToolCall {
                    index: tc.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                    id: tc
                        .get("id")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    name: tc
                        .pointer("/function/name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    arguments: tc
                        .pointer("/function/arguments")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    let usage = parse_usage(v.get("usage"));
    let finish_reason = v
        .pointer("/choices/0/finish_reason")
        .and_then(|x| x.as_str())
        .map(str::to_string);

    // Treat `finish_reason == "stop"` (or `length`, `tool_calls`, etc.)
    // as the terminator — emit `Usage` if the server bothered to send
    // it, else let the `[DONE]` sentinel close the stream.
    if finish_reason.is_some() && content.is_none() && tool_calls.is_empty() {
        return Some(ParsedSseEvent::Chunk {
            content,
            tool_calls,
            usage,
        });
    }

    Some(ParsedSseEvent::Chunk {
        content,
        tool_calls,
        usage,
    })
}

fn parse_usage(v: Option<&Value>) -> Option<Usage> {
    // `"usage": null` is what most providers put on every chunk except
    // the last one (DeepSeek does exactly that). It means "no usage
    // yet" — not "a usage of zero". Treating it as a zeroed usage made
    // the consumer treat the *first* chunk as the final one and close
    // the stream before a single token arrived.
    let obj = v?.as_object()?;
    let field = |name: &str| obj.get(name).and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    let prompt_tokens = field("prompt_tokens");
    let completion_tokens = field("completion_tokens");
    let total_tokens = field("total_tokens");
    // An object without any token counter carries no information — the
    // stream must not be terminated on it.
    if prompt_tokens == 0 && completion_tokens == 0 && total_tokens == 0 {
        return None;
    }
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
    })
}

fn map_error_code(code: &str, _message: &str) -> AppError {
    match code {
        "rate_limit_exceeded" => AppError::UpstreamLlmRateLimit,
        "timeout" | "request_timeout" => AppError::UpstreamLlmTimeout,
        _ => AppError::UpstreamLlmError,
    }
}

#[derive(Debug, Clone, Copy)]
enum FrameOutcome {
    Continue,
    Closed,
    Errored,
}

// ============================================================================
// Request body builder
// ============================================================================

fn build_request_body(messages: &[ChatMessage], options: &ChatOptions) -> Value {
    let mut msgs: Vec<Value> = Vec::with_capacity(messages.len() + 1);

    if let Some(sys) = &options.system_prompt {
        if !sys.is_empty() {
            msgs.push(json!({ "role": "system", "content": sys }));
        }
    }
    for m in messages {
        let role = match m.role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
        };
        let mut obj = json!({ "role": role, "content": m.content });
        if m.role == ChatRole::Tool {
            if let Some(id) = &m.tool_call_id {
                obj["tool_call_id"] = json!(id);
            }
        }
        if let Some(calls) = &m.tool_calls {
            if !calls.is_empty() {
                obj["tool_calls"] = json!(calls
                    .iter()
                    .map(|c| json!({
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": c.name,
                            "arguments": c.arguments.to_string(),
                        }
                    }))
                    .collect::<Vec<_>>());
                // The OpenAI schema requires `content` to be null (not an
                // empty string) on an assistant turn that only calls tools.
                if m.content.is_empty() {
                    obj["content"] = Value::Null;
                }
            }
        }
        msgs.push(obj);
    }

    let mut body = json!({
        "model": options.model,
        "messages": msgs,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(t) = options.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(m) = options.max_tokens {
        body["max_tokens"] = json!(m);
    }
    if let Some(tools) = &options.tools {
        if !tools.is_empty() {
            body["tools"] = json!(tools
                .iter()
                .map(|t| json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                }))
                .collect::<Vec<_>>());
            body["tool_choice"] = json!("auto");
        }
    }
    body
}

// ============================================================================
// Factory — selected by env `LLM_PROVIDER`
// ============================================================================

/// Read the `LLM_PROVIDER` env var and return the corresponding
/// provider. The only supported provider today is `openai_compat`
/// (which is also the default if unset, since the AI streaming
/// contract is built around OpenAI's schema).
pub fn provider_from_env() -> Arc<dyn LlmProvider> {
    let kind = std::env::var("LLM_PROVIDER").unwrap_or_else(|_| "openai_compat".into());
    match kind.as_str() {
        "openai_compat" | "" => Arc::new(OpenAiCompatProvider::new()),
        // Future: branch on "anthropic", "gemini", …
        other => {
            tracing::warn!(
                provider = other,
                "unknown LLM_PROVIDER, falling back to openai_compat"
            );
            Arc::new(OpenAiCompatProvider::new())
        }
    }
}

// ============================================================================
// Tests — pure SSE parser + body builder
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sse_chunk_with_content_delta() {
        let frame = r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#;
        match parse_sse_frame(frame).unwrap() {
            ParsedSseEvent::Chunk { content, .. } => assert_eq!(content.as_deref(), Some("你好")),
            _ => panic!("expected chunk"),
        }
    }

    #[test]
    fn parse_sse_done_sentinel() {
        let frame = "data: [DONE]";
        assert!(matches!(
            parse_sse_frame(frame).unwrap(),
            ParsedSseEvent::Done
        ));
    }

    /// DeepSeek (and most OpenAI-compatible servers) put `"usage": null`
    /// on every chunk but the last. Reading that as a zeroed usage made
    /// the consumer treat the *first* chunk as the final one — the stream
    /// closed before a single token was emitted and the UI showed an
    /// empty reply.
    #[test]
    fn a_null_usage_is_not_a_usage() {
        assert!(parse_usage(Some(&serde_json::json!(null))).is_none());
        assert!(parse_usage(Some(&serde_json::json!({}))).is_none());
        let u = parse_usage(Some(&serde_json::json!({
            "prompt_tokens": 90,
            "completion_tokens": 2048,
            "total_tokens": 2138,
        })))
        .expect("real usage");
        assert_eq!(u.total_tokens, 2138);
        assert_eq!(u.completion_tokens, 2048);
    }

    /// A chunk whose usage is null must not terminate the stream — the
    /// content delta in the same chunk still has to be delivered.
    #[test]
    fn a_null_usage_chunk_keeps_its_content() {
        let frame = r#"data: {"choices":[{"delta":{"content":"你好","reasoning_content":null}}],"usage":null}"#;
        match parse_sse_frame(frame).unwrap() {
            ParsedSseEvent::Chunk { content, usage, .. } => {
                assert_eq!(content.as_deref(), Some("你好"));
                assert!(usage.is_none(), "null usage must not be reported");
            }
            _ => panic!("expected chunk"),
        }
    }

    /// The frame splitter must consume the separator along with the
    /// frame. Leaving it behind made every lookup match at index 0 with
    /// an empty frame, so the parse loop spun forever and the stream
    /// never delivered a token.
    #[test]
    fn take_frame_consumes_the_separator() {
        let mut buf = String::from("data: one\n\ndata: two\n\npartial");
        assert_eq!(take_frame(&mut buf).as_deref(), Some("data: one"));
        assert_eq!(take_frame(&mut buf).as_deref(), Some("data: two"));
        // The trailing partial frame has no separator yet.
        assert_eq!(take_frame(&mut buf), None);
        assert_eq!(buf, "partial");
    }

    #[test]
    fn take_frame_handles_crlf_separators() {
        let mut buf = String::from("data: one\r\n\r\ndata: two\r\n\r\n");
        assert_eq!(take_frame(&mut buf).as_deref(), Some("data: one"));
        assert_eq!(take_frame(&mut buf).as_deref(), Some("data: two"));
        assert_eq!(take_frame(&mut buf), None);
    }

    /// A realistic DeepSeek body: a long run of reasoning chunks, then the
    /// content chunks, then the final usage frame. Every content delta
    /// must come out, in order.
    #[test]
    fn a_reasoning_model_body_yields_every_content_delta() {
        let mut body = String::new();
        body.push_str(
            r#"data: {"choices":[{"delta":{"role":"assistant","content":null,"reasoning_content":"思考"}}],"usage":null}"#,
        );
        body.push_str("\n\n");
        body.push_str(
            r#"data: {"choices":[{"delta":{"content":"你好","reasoning_content":null}}],"usage":null}"#,
        );
        body.push_str("\n\n");
        body.push_str(
            r#"data: {"choices":[{"delta":{"content":"世界","reasoning_content":null}}],"usage":null}"#,
        );
        body.push_str("\n\n");
        body.push_str(
            r#"data: {"choices":[{"delta":{"content":"","reasoning_content":null},"finish_reason":"stop"}],"usage":{"prompt_tokens":9,"completion_tokens":7,"total_tokens":16}}"#,
        );
        body.push_str("\n\n");

        let mut buffer = body.clone();
        let mut content = String::new();
        let mut usage = None;
        let mut frames = 0;
        while let Some(frame) = take_frame(&mut buffer) {
            frames += 1;
            if let ParsedSseEvent::Chunk {
                content: c,
                usage: u,
                ..
            } = parse_sse_frame(&frame).unwrap()
            {
                if let Some(c) = c {
                    content.push_str(&c);
                }
                if u.is_some() {
                    usage = u;
                }
            }
        }
        assert_eq!(frames, 4);
        assert_eq!(content, "你好世界");
        assert_eq!(usage.map(|u| u.total_tokens), Some(16));
    }

    #[test]
    fn parse_sse_error_envelope() {
        let frame = r#"data: {"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#;
        match parse_sse_frame(frame).unwrap() {
            ParsedSseEvent::Error { code, message } => {
                assert_eq!(code, "rate_limit_exceeded");
                assert_eq!(message, "slow down");
            }
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn parse_sse_chunk_with_usage_terminates() {
        let frame = r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":7,"total_tokens":10}}"#;
        match parse_sse_frame(frame).unwrap() {
            ParsedSseEvent::Chunk { usage, .. } => {
                let u = usage.expect("usage should be parsed");
                assert_eq!(u.total_tokens, 10);
            }
            _ => panic!("expected chunk"),
        }
    }

    #[test]
    fn parse_sse_heartbeat_comment_is_ignored() {
        let frame = ": keep-alive";
        assert!(matches!(
            parse_sse_frame(frame).unwrap(),
            ParsedSseEvent::Heartbeat
        ));
    }

    #[test]
    fn parse_sse_multi_line_data_joined_with_newline() {
        let frame = "data: line-one\ndata: line-two";
        // Joined → `line-one\nline-two` → not valid JSON → falls into
        // the Error branch (parser is strict; the wire shouldn't emit
        // multi-line data for chat-completions).
        match parse_sse_frame(frame).unwrap() {
            ParsedSseEvent::Error { .. } => {}
            _ => panic!("expected error from invalid multi-line JSON"),
        }
    }

    #[test]
    fn build_request_body_includes_system_prompt() {
        let msgs = vec![ChatMessage {
            role: ChatRole::User,
            content: "hi".into(),
            tool_call_id: None,
            tool_calls: None,
        }];
        let opts = ChatOptions {
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4o-mini".into(),
            temperature: Some(0.7),
            max_tokens: Some(2048),
            system_prompt: Some("你是股小二".into()),
            tools: None,
        };
        let body = build_request_body(&msgs, &opts);
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["temperature"], 0.7);
        assert_eq!(body["max_tokens"], 2048);
        assert_eq!(body["stream"], true);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "你是股小二");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "hi");
    }

    #[test]
    fn build_request_body_skips_empty_system_prompt() {
        let msgs = vec![ChatMessage {
            role: ChatRole::User,
            content: "hi".into(),
            tool_call_id: None,
            tool_calls: None,
        }];
        let opts = ChatOptions {
            base_url: "".into(),
            model: "gpt-4o-mini".into(),
            system_prompt: Some(String::new()),
            ..Default::default()
        };
        let body = build_request_body(&msgs, &opts);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
    }

    #[test]
    fn url_strips_trailing_slash() {
        let base = "https://api.example.com/v1/";
        let url = format!("{}/chat/completions", base.trim_end_matches('/'));
        assert_eq!(url, "https://api.example.com/v1/chat/completions");
    }

    #[test]
    fn map_error_code_known_codes() {
        assert_eq!(
            map_error_code("rate_limit_exceeded", ""),
            AppError::UpstreamLlmRateLimit
        );
        assert_eq!(map_error_code("timeout", ""), AppError::UpstreamLlmTimeout);
        assert_eq!(map_error_code("unknown", ""), AppError::UpstreamLlmError);
    }

    #[test]
    fn usage_default_is_zero() {
        let u = Usage::default();
        assert_eq!(u.total_tokens, 0);
    }

    #[test]
    fn chat_role_serialises_lowercase() {
        assert_eq!(
            serde_json::to_string(&ChatRole::Assistant).unwrap(),
            "\"assistant\""
        );
        assert_eq!(
            serde_json::to_string(&ChatRole::System).unwrap(),
            "\"system\""
        );
    }
}
