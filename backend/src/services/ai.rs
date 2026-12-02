//! AI 共用基建 —— 凭据加载 + SSE 帧编码。
//!
//! 大盘复盘与个股分析共用同一份模型配置（供应商 / Base URL / 模型名 /
//! API Key），都由「设置 → AI 模型」写入 `settings` 表，API Key 用
//! AES-256-GCM 加密落库。
//!
//! 这里只保留两个共用件：
//!   1. [`load_ai_creds`] —— 读取并解密当前用户的模型配置；
//!   2. [`SseFrame`] / [`sse_body_stream`] —— 把模型事件编码成
//!      `text/event-stream` 响应体。
//!
//! 提示词工程在 `services/recap.rs` 与 `services/stock_analysis.rs`，
//! 帧泵与心跳保活在 `services/ai_stream.rs`。

use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use crate::crypto;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// Per-user AI config (provider, base_url, model, decrypted api_key).
/// Returns `ForbiddenAiKeyMissing` if any required field is
/// absent — the streaming endpoint maps this to HTTP 400 (SPEC §4.9).
pub struct AiCreds {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    pub system_prompt: Option<String>,
}

/// Load the per-user AI credentials (provider, base URL, model, decrypted
/// API key) plus the optional custom system prompt.
///
/// Shared by the market recap and the stock analysis — both talk to the
/// same configured model.
pub async fn load_ai_creds(state: &AppState, user_id: Uuid) -> AppResult<AiCreds> {
    type AiCredsRow = (
        Option<String>,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<String>,
        Option<String>,
        Option<f64>,
        Option<i32>,
    );
    let row: Option<AiCredsRow> =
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

    // Optional per-user system prompt — the feature prompts override it
    // when it is present.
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

/// One SSE frame written to the wire.
#[derive(Debug, Serialize)]
pub struct SseFrame<'a> {
    pub event: &'a str,
    pub data: Value,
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
    use serde_json::json;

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
