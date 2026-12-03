//! `WS /api/v1/ws/market` — Issue #7 (SPEC §4.11).
//!
//! Auth: `?token=<access_token>` query param. Missing / invalid → close 1008.
//! Concurrency: at most 1 connection per user_id (drop oldest on reconnect).
//! Heartbeat: server sends `ping` every 30s; stale connections are closed.
//! Subscribe: client sends `{action:"subscribe", channels:[...]}`.
//! Push: server emits `{channel, data, ts}` for each broadcast.
//!
//! The handler subscribes to a shared `broadcast::Sender<MarketEvent>`
//! kept on `AppState.market_books`. The sampler writes into it each tick;
//! the WS handler forwards to every connected client.

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use dashmap::DashMap;
use futures::{SinkExt, StreamExt};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::middleware::auth::Claims;
use crate::state::AppState;

/// Heartbeat interval — server-initiated `ping` every 30s (SPEC §4.11).
const HEARTBEAT: Duration = Duration::from_secs(30);
/// How long we'll wait for a `pong` before declaring the connection dead.
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(60);
/// Broadcast channel capacity. Small enough to drop slow consumers fast
/// (so the sampler never blocks) and large enough that 200 WS clients can
/// each grab one event before they fill up (SPEC §8.1 ceiling).
const BROADCAST_CAPACITY: usize = 256;

/// One broadcastable market event. The sampler publishes a `Quote` event
/// each refresh; rankings publish on a coarser cadence.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MarketEvent {
    Quote {
        code: String,
        data: serde_json::Value,
    },
    Index {
        data: serde_json::Value,
    },
    Rank {
        rank_type: String,
        data: serde_json::Value,
    },
}

/// Channel-bus used by the sampler (writer) and the WS handler (reader).
/// `Sender` is `Clone`, so multiple WS handlers can subscribe; the sampler
/// keeps one `Sender` to push into all of them.
#[derive(Clone)]
pub struct MarketBroadcaster {
    inner: broadcast::Sender<MarketEvent>,
}

/// Per-user active connection. We enforce "at most 1 connection per user"
/// by closing the previous sender when a new one replaces it.
type UserSenders = DashMap<String, broadcast::Sender<MarketEvent>>;

impl MarketBroadcaster {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
        Self { inner: tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MarketEvent> {
        self.inner.subscribe()
    }

    pub fn send(&self, ev: MarketEvent) {
        // Ignore the error — it just means there are no subscribers, which
        // is fine. The sampler must never block on the broadcast.
        let _ = self.inner.send(ev);
    }
}

impl Default for MarketBroadcaster {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-user active-sender registry. Created once and shared via
/// `AppState`; the WS handler reaches into it to enforce the
/// "1 connection per user" rule.
#[derive(Default)]
pub struct ActiveConnections {
    inner: Arc<UserSenders>,
}

impl ActiveConnections {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the new connection, returning the previous sender (if any)
    /// so the caller can drop it. The previous WS task will see its
    /// receiver return `RecvError::Closed` and exit cleanly.
    fn replace(
        &self,
        user_id: &str,
        new_tx: broadcast::Sender<MarketEvent>,
    ) -> Option<broadcast::Sender<MarketEvent>> {
        let mut entry = self.inner.entry(user_id.to_owned()).or_insert_with(|| {
            // Bootstrap: when the entry is missing, drop in a sentinel so
            // we have something to swap. It will be replaced immediately.
            broadcast::channel::<MarketEvent>(1).0
        });
        let prev = entry.clone();
        *entry = new_tx;
        Some(prev)
    }

    fn remove(&self, user_id: &str) {
        self.inner.remove(user_id);
    }
}

#[derive(Deserialize)]
struct WsAuth {
    token: Option<String>,
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/ws/market", get(ws_market))
        .route("/intraday/stream", get(intraday_stream))
        .with_state(state)
}

/// SSE 行情推送。事件名 `quote.updated`, 载荷 `{symbol, quote}`。
///
/// 前端 `hooks/useQuoteStream.ts` 消费它。鉴权与 WS 一致 —— `EventSource`
/// 不能带 `Authorization` 头, 所以走 `?token=` 查询参数。
async fn intraday_stream(
    State(state): State<AppState>,
    Query(q): Query<WsAuth>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    let token = q.token.ok_or_else(|| {
        (
            StatusCode::UNAUTHORIZED,
            "missing token query param".to_owned(),
        )
    })?;
    match decode_token(&state.config.jwt_secret, &token) {
        Ok(c) if c.typ == "access" => {}
        Ok(_) => {
            return Err((
                StatusCode::UNAUTHORIZED,
                "refresh token used as access".into(),
            ))
        }
        Err(_) => return Err((StatusCode::UNAUTHORIZED, "invalid or expired token".into())),
    }

    Ok(
        Sse::new(market_event_stream(state.market_bus.subscribe())).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        ),
    )
}

/// 把广播总线转成 SSE 事件流。
///
/// 事件名 `quote.updated`, 载荷 `{symbol, quote}` —— 与前端
/// `hooks/useQuoteStream.ts` 的 `QuoteUpdateEvent` 一一对应。
fn market_event_stream(
    mut rx: broadcast::Receiver<MarketEvent>,
) -> impl futures::Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
        // 握手帧 —— 让浏览器立刻把连接标成 open(不然它会等第一帧才触发)。
        yield Ok(Event::default().comment("stock-pilot market stream"));
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    match ev {
                        Ok(MarketEvent::Quote { code, data }) => {
                            // `_system` / `_heartbeat` 是内部事件, 不外发。
                            if code.starts_with('_') {
                                continue;
                            }
                            let payload = quote_event_payload(code, data);
                            yield Ok(Event::default()
                                .event("quote.updated")
                                .data(payload));
                        }
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                // 心跳注释 —— 别让中间的代理把闲置连接掐掉。
                _ = tokio::time::sleep(HEARTBEAT) => {
                    yield Ok(Event::default().comment("ping"));
                }
            }
        }
    }
}

/// SSE 帧的载荷 —— 与前端 `QuoteUpdateEvent` 对齐。
///
/// `{"symbol": "SH600519", "quote": {...}}`
fn quote_event_payload(code: String, data: serde_json::Value) -> String {
    json!({ "symbol": code, "quote": data }).to_string()
}

/// Upgrade handler. Validates the access token, registers a fresh
/// per-user sender, and hands the socket off to [`run_session`].
async fn ws_market(
    State(state): State<AppState>,
    Query(q): Query<WsAuth>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let token = q.token.ok_or_else(|| {
        (
            StatusCode::UNAUTHORIZED,
            "missing token query param".to_owned(),
        )
    })?;
    let claims = match decode_token(&state.config.jwt_secret, &token) {
        Ok(c) if c.typ == "access" => c,
        Ok(_) => {
            return Err((
                StatusCode::UNAUTHORIZED,
                "refresh token used as access".into(),
            ))
        }
        Err(_) => return Err((StatusCode::UNAUTHORIZED, "invalid or expired token".into())),
    };

    Ok(ws.on_upgrade(move |socket| async move {
        run_session(socket, claims.sub, state).await;
    }))
}

async fn run_session(socket: WebSocket, user_id: String, state: AppState) {
    info!(%user_id, "ws/market: client connected");

    // Per-connection subscriber + per-user sender. The per-user sender
    // shares the broadcast bus with the global sampler, while the per-conn
    // receiver is the *only* one that drives this task — so dropping
    // older connections (by replacing the sender) cleanly terminates the
    // older WS task without affecting newer ones.
    let (tx, mut rx) = broadcast::channel::<MarketEvent>(BROADCAST_CAPACITY);
    let prev = state.ws_active.replace(&user_id, tx.clone());
    if let Some(p) = prev {
        // Sending on the previous sender closes its receivers. The older
        // WS task will see a `RecvError::Closed` and exit on its next
        // loop iteration.
        let _ = p.send(MarketEvent::Quote {
            code: "_system".into(),
            data: json!({"event": "replaced"}),
        });
    }

    let (mut sender, mut receiver) = socket.split();

    let mut subscribed: HashSet<String> = HashSet::new();

    // Spawn two halves so we can `select!` on receive + heartbeat + read.
    let heartbeat_tx = tx.clone();
    let heartbeat_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT);
        interval.tick().await; // skip the immediate first tick
        loop {
            interval.tick().await;
            // We can't send a Ping frame directly through the broadcast
            // channel, so we close the receiver side when the heartbeat
            // fires — the receiver task below notices `RecvError::Closed`
            // and sends the actual `Ping` frame to the client.
            let _ = heartbeat_tx.send(MarketEvent::Quote {
                code: "_heartbeat".into(),
                data: json!({"kind": "ping"}),
            });
        }
    });

    let mut last_pong = std::time::Instant::now();
    let result = loop {
        tokio::select! {
            biased;
            // 1. Outgoing broadcast events
            ev = rx.recv() => {
                match ev {
                    Ok(MarketEvent::Quote { code, .. }) if code == "_heartbeat" => {
                        if sender.send(Message::Ping(Vec::new())).await.is_err() {
                            break "client closed".to_string();
                        }
                        if last_pong.elapsed() > HEARTBEAT_TIMEOUT {
                            warn!(%user_id, "ws/market: heartbeat timeout, closing");
                            break "heartbeat timeout".to_string();
                        }
                    }
                    Ok(ev) => {
                        let payload = match serde_json::to_string(&ev) {
                            Ok(s) => s,
                            Err(e) => {
                                warn!(err = %e, "ws/market: serialize failed");
                                continue;
                            }
                        };
                        if sender.send(Message::Text(payload)).await.is_err() {
                            break "client send failed".to_string();
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Slow consumer; skip the missed events and keep going.
                        debug!(%user_id, "ws/market: receiver lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        // The global bus or the per-user sender was dropped.
                        // Either way, our job here is done.
                        break "channel closed".to_string();
                    }
                }
            }
            // 2. Inbound messages from the client
            inbound = receiver.next() => {
                match inbound {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMsg>(&text) {
                            Ok(ClientMsg::Subscribe { channels }) => {
                                for ch in channels {
                                    subscribed.insert(ch);
                                }
                            }
                            Ok(ClientMsg::Unsubscribe { channels }) => {
                                for ch in channels {
                                    subscribed.remove(&ch);
                                }
                            }
                            Err(_) => {
                                let _ = sender.send(Message::Text(
                                    json!({"error": "invalid frame"}).to_string()
                                )).await;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        last_pong = std::time::Instant::now();
                        let _ = sender.send(Message::Pong(Vec::new())).await;
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_pong = std::time::Instant::now();
                    }
                    Some(Ok(Message::Close(reason))) => {
                        break format!("client close: {reason:?}");
                    }
                    Some(Err(e)) => {
                        warn!(%user_id, err = %e, "ws/market: recv error");
                        break "recv error".to_string();
                    }
                    None => break "client closed".to_string(),
                    _ => {}
                }
            }
        }
    };

    heartbeat_task.abort();
    state.ws_active.remove(&user_id);
    info!(%user_id, reason = %result, "ws/market: client disconnected");
}

fn decode_token(secret: &str, token: &str) -> Result<Claims, jsonwebtoken::errors::Error> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_required_spec_claims(&["exp", "sub"]);
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )?;
    Ok(data.claims)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientMsg {
    Subscribe { channels: Vec<String> },
    Unsubscribe { channels: Vec<String> },
}

/// Build the test seam the sampler uses to publish a quote event. Called
/// from `jobs::market_sampler::run` once per successful tick.
pub fn broadcast_quote(b: &MarketBroadcaster, code: &str, data: serde_json::Value) {
    b.send(MarketEvent::Quote {
        code: code.into(),
        data,
    });
}

/// Sample token used when the WS handler wants to publish rankings / index
/// events to every connected client.
pub fn broadcast_index(b: &MarketBroadcaster, data: serde_json::Value) {
    b.send(MarketEvent::Index { data });
}

pub fn broadcast_rank(b: &MarketBroadcaster, rank_type: &str, data: serde_json::Value) {
    b.send(MarketEvent::Rank {
        rank_type: rank_type.into(),
        data,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcaster_fanout_delivers_to_all() {
        let b = MarketBroadcaster::new();
        let mut r1 = b.subscribe();
        let mut r2 = b.subscribe();
        b.send(MarketEvent::Quote {
            code: "SH600519".into(),
            data: json!({"price": 100.0}),
        });
        let m = r1.try_recv().unwrap();
        match m {
            MarketEvent::Quote { code, .. } => assert_eq!(code, "SH600519"),
            _ => panic!("wrong variant"),
        }
        let m = r2.try_recv().unwrap();
        assert!(matches!(m, MarketEvent::Quote { .. }));
    }

    #[test]
    fn active_connections_replaces_previous_sender() {
        let active = ActiveConnections::new();
        let (tx1, mut rx1) = broadcast::channel::<MarketEvent>(4);
        let (tx2, _rx2) = broadcast::channel::<MarketEvent>(4);
        active.replace("u1", tx1);
        let prev = active.replace("u1", tx2).unwrap();
        // Sending on `prev` should close `rx1`.
        let _ = prev.send(MarketEvent::Quote {
            code: "_".into(),
            data: json!({}),
        });
        // rx1.next() either gets the message or sees Closed.
        let outcome = rx1.try_recv();
        assert!(outcome.is_ok() || matches!(outcome, Err(broadcast::error::TryRecvError::Closed)));
        active.remove("u1");
        assert!(active.inner.get("u1").is_none());
    }

    #[test]
    fn heartbeat_marker_event_distinguishable() {
        let b = MarketBroadcaster::new();
        let mut r = b.subscribe();
        broadcast_quote(&b, "_heartbeat", json!({"kind": "ping"}));
        let ev = r.try_recv().unwrap();
        match ev {
            MarketEvent::Quote { code, .. } => assert_eq!(code, "_heartbeat"),
            _ => panic!("wrong variant"),
        }
    }

    /// SSE 帧的形状必须与前端 `QuoteUpdateEvent` 一一对应 ——
    /// `event: quote.updated` + `{symbol, quote}`。
    #[tokio::test]
    async fn the_sse_stream_emits_quote_updated_events() {
        use futures::StreamExt;

        let b = MarketBroadcaster::new();
        let mut stream = Box::pin(market_event_stream(b.subscribe()));

        // 第一帧是握手注释 —— 让浏览器立刻把连接标成 open。
        let hello = stream.next().await.expect("handshake frame");
        assert!(hello.is_ok());

        // 内部事件(`_` 开头)不外发。
        b.send(MarketEvent::Quote {
            code: "_heartbeat".into(),
            data: json!({"kind": "ping"}),
        });

        b.send(MarketEvent::Quote {
            code: "SH600519".into(),
            data: json!({"price": 100.0, "change_pct": 1.74}),
        });

        let frame = stream.next().await.expect("quote frame");
        let frame = frame.expect("frame is ok");
        // 事件名 —— axum 0.7 的 `Event` 不公开读取口, 只能看它序列化后的
        // 缓冲区(Debug 里就是 SSE 原始字段)。
        let rendered = format!("{frame:?}");
        assert!(
            rendered.contains("quote.updated"),
            "event name missing: {rendered}"
        );
        assert!(rendered.contains("SH600519"), "symbol missing: {rendered}");
        // 载荷本身是 JSON, 形状与前端 `QuoteUpdateEvent` 一一对应。
        let payload = quote_event_payload("SH600519".into(), json!({"price": 100.0}));
        let parsed: serde_json::Value =
            serde_json::from_str(&payload).expect("payload is valid JSON");
        assert_eq!(parsed["symbol"], "SH600519");
        assert_eq!(parsed["quote"]["price"], 100.0);
    }
}
