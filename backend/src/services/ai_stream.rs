//! 流式输出的共用基建 —— SSE 帧泵 + 心跳保活。
//!
//! 为什么需要心跳：推理型模型在返回首包之前可能思考数分钟，此时连接上
//! 一个字节都没有。nginx 与浏览器代理会按空闲超时切断连接，前端只看到
//! 一个裸 network error。空闲期插入 `ping` 帧保活即可解决。
//!
//! 帧格式沿用本项目既有约定（见 `frontend/src/api/sse.ts`）：
//!
//! ```
//! event: message.delta
//! data: {"content":"..."}
//! ```

use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::mpsc;

use crate::adapters::llm::StreamEvent;
use crate::services::ai::SseFrame;

/// 空闲多久之后插入一个心跳帧。
pub const HEARTBEAT_SECONDS: u64 = 15;

/// Turn a provider event stream into SSE frames, injecting a `ping`
/// frame whenever the upstream has been silent for longer than
/// `HEARTBEAT_SECONDS`.
///
/// `map` turns a provider event into zero or one frame. Returning
/// `None` drops the event (used for events the surface does not
/// surface, e.g. the token usage of a report stream).
///
/// Dropping the returned receiver aborts the upstream request — the
/// provider's channel closes and the HTTP call is cancelled.
pub fn spawn_sse_pump<F>(
    mut rx: mpsc::Receiver<StreamEvent>,
    mut map: F,
) -> mpsc::Receiver<SseFrame<'static>>
where
    F: FnMut(StreamEvent) -> Option<SseFrame<'static>> + Send + 'static,
{
    let (tx, out) = mpsc::channel::<SseFrame<'static>>(32);
    tokio::spawn(async move {
        let period = Duration::from_secs(HEARTBEAT_SECONDS);
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_activity = Instant::now();

        loop {
            tokio::select! {
                biased;
                maybe = rx.recv() => {
                    let Some(ev) = maybe else { break };
                    last_activity = Instant::now();
                    if let Some(frame) = map(ev) {
                        if tx.send(frame).await.is_err() {
                            break; // consumer went away
                        }
                    }
                }
                _ = ticker.tick() => {
                    // Only ping when the upstream has actually been idle —
                    // a busy stream must not be interleaved with noise.
                    if last_activity.elapsed() >= period {
                        last_activity = Instant::now();
                        let frame = SseFrame {
                            event: "ping",
                            data: json!({}),
                        };
                        if tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
    out
}

/// Map a provider event to the shared SSE frames used by every AI surface.
///
/// `message.delta` carries the incremental text, `message.done`
/// closes the happy path, `error` carries the stable error code.
pub fn map_text_event(ev: StreamEvent) -> Option<SseFrame<'static>> {
    match ev {
        StreamEvent::Token(text) => Some(SseFrame {
            event: "message.delta",
            data: json!({ "content": text }),
        }),
        StreamEvent::Done(_) => Some(SseFrame {
            event: "message.done",
            data: json!({}),
        }),
        StreamEvent::Error(err) => Some(SseFrame {
            event: "error",
            data: json!({ "code": err.code(), "message": err.to_string() }),
        }),
        StreamEvent::ToolCall(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;

    #[tokio::test]
    async fn pump_forwards_tokens_and_closes_on_done() {
        let (tx, rx) = mpsc::channel::<StreamEvent>(4);
        let mut out = spawn_sse_pump(rx, map_text_event);
        tx.send(StreamEvent::Token("你".into())).await.unwrap();
        tx.send(StreamEvent::Token("好".into())).await.unwrap();
        tx.send(StreamEvent::Done(Default::default()))
            .await
            .unwrap();
        drop(tx);

        let mut frames = Vec::new();
        while let Some(frame) = out.recv().await {
            frames.push(frame);
        }
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].event, "message.delta");
        assert_eq!(frames[1].data["content"], "好");
        assert_eq!(frames[2].event, "message.done");
    }

    #[tokio::test]
    async fn pump_maps_errors_to_the_error_frame() {
        let (tx, rx) = mpsc::channel::<StreamEvent>(4);
        let mut out = spawn_sse_pump(rx, map_text_event);
        tx.send(StreamEvent::Error(AppError::UpstreamLlmTimeout))
            .await
            .unwrap();
        drop(tx);

        let frame = out.recv().await.expect("one frame");
        assert_eq!(frame.event, "error");
        assert_eq!(frame.data["code"], "upstream.llm_timeout");
    }
}
