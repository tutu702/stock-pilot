//! Per-user fixed-window rate limiter (Redis-backed).
//!
//! Implements a fixed-window counter keyed on the caller's identity:
//!  - for protected routes: user_id
//!  - for public routes:  client IP
//!
//! SPEC §7.4 lists the per-endpoint limits:
//!   - generic API:   60 req / min / user
//!   - login:         5   / 5 min / IP → 423 (handled in Issue #3, not here)
//!   - verify-code:   1   / min / email + 10 / day / email (Issue #4)
//!   - AI streaming:  20  / hour / user + 100 / day / user (Issue #12)
//!
//! This middleware applies the **generic 60/min/user** policy. Endpoints
//! with tighter limits layer their own checks (see Issue #3 login route).

use std::time::Duration;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use redis::AsyncCommands;

use crate::error::AppError;
use crate::middleware::auth::{user_from, UserContext};
use crate::state::AppState;

pub const WINDOW: Duration = Duration::from_secs(60);
pub const GENERIC_LIMIT_PER_WINDOW: u32 = 60;

/// Identify the rate-limit bucket key for this request.
///
/// Order of preference (per SPEC §7.4):
///   1. Authenticated user_id (when the request passed auth middleware)
///   2. Caller IP (fallback)
fn bucket_key(req: &Request, ip_fallback: Option<&str>) -> String {
    if let Ok(UserContext { user_id, .. }) = user_from(req) {
        return format!("rl:user:{user_id}");
    }
    match ip_fallback {
        Some(ip) => format!("rl:ip:{ip}"),
        None => "rl:ip:unknown".to_string(),
    }
}

/// Middleware factory for the generic 60/min limit.
///
/// `state.redis` is `None` in tests (`AppState::dummy`) and during the very
/// first seconds of boot before Issue #2's Redis bootstrap completes — we
/// fail-open in both cases so the service stays available even when the cache
/// is cold.
pub async fn middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let Some(mut conn) = state.redis.clone() else {
        tracing::debug!("rate-limit: redis not configured, skipping check");
        return next.run(req).await;
    };

    let key = bucket_key(
        &req,
        req.extensions().get::<ClientIp>().map(|c| c.0.as_str()),
    );
    let count: u32 = match conn.incr(&key, 1).await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(err = %e, "rate-limit: redis incr failed, failing open");
            return next.run(req).await;
        }
    };
    if count == 1 {
        let _: redis::RedisResult<()> = conn.expire(&key, WINDOW.as_secs() as i64).await;
    }

    if count > GENERIC_LIMIT_PER_WINDOW {
        return AppError::RateLimitExceeded.into_response();
    }
    next.run(req).await
}

/// Connect-info extension carrying the caller IP. Set by main.rs (or
/// any middleware that has access to the connection) — absent in tests.
#[derive(Debug, Clone)]
pub struct ClientIp(pub String);

#[cfg(test)]
mod tests {
    use super::*;

    /// Sanity check on the bucket-key strategy. We can't exercise the Redis
    /// path without a live server, but the public path is deterministic.
    #[test]
    fn bucket_key_prefers_user_id() {
        use axum::body::Body;
        let mut req = axum::http::Request::builder()
            .uri("/")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(UserContext {
            user_id: "alice".into(),
            token_type: "access".into(),
        });
        req.extensions_mut().insert(ClientIp("1.2.3.4".into()));

        assert_eq!(bucket_key(&req, Some("1.2.3.4")), "rl:user:alice");
    }

    #[test]
    fn bucket_key_falls_back_to_ip() {
        use axum::body::Body;
        let req = axum::http::Request::builder()
            .uri("/")
            .body(Body::empty())
            .unwrap();

        assert_eq!(bucket_key(&req, Some("9.9.9.9")), "rl:ip:9.9.9.9");
        assert_eq!(bucket_key(&req, None), "rl:ip:unknown");
    }
}
