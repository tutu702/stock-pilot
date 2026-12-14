//! Per-user KV preference store.
//!
//! User-scoped key-value JSON store backed by the `user_preference` table.
//! Used to persist settings across devices (e.g. column customization).
//!
//! Redis cache:
//!   - `user:pref:{user_id}:{key}` — JSON value
//!   - TTL 60s
//!   - Invalidate on write
use redis::AsyncCommands;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

const PREF_CACHE_TTL: u64 = 60;

fn cache_key(user_id: Uuid, key: &str) -> String {
    format!("user:pref:{user_id}:{key}")
}

/// Get a single preference. Returns `None` if key absent.
pub async fn get(state: &AppState, user_id: Uuid, key: &str) -> AppResult<Option<Value>> {
    let ck = cache_key(user_id, key);

    // 1) Redis cache
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        match conn.get::<_, Option<String>>(&ck).await {
            Ok(Some(json)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&json) {
                    return Ok(Some(v));
                }
            }
            _ => {} // miss or redis error → fall through to DB
        }
    }

    // 2) DB
    let row: Option<(Value,)> =
        sqlx::query_as("SELECT value FROM user_preference WHERE user_id = $1 AND key = $2")
            .bind(user_id)
            .bind(key)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("user_preference get: {e}")))?;

    let Some((value,)) = row else {
        return Ok(None);
    };

    // 3) Write back to cache
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        if let Ok(json) = serde_json::to_string(&value) {
            let _: redis::RedisResult<()> = conn.set_ex(&ck, json, PREF_CACHE_TTL).await;
        }
    }

    Ok(Some(value))
}

/// Set (UPSERT) a preference. Returns the persisted value.
pub async fn set(state: &AppState, user_id: Uuid, key: &str, value: Value) -> AppResult<Value> {
    if key.is_empty() || key.len() > 64 {
        return Err(AppError::ValidationRequired);
    }
    // Key allowlist prevents dirty data; can be relaxed later.
    if !is_allowed_key(key) {
        return Err(AppError::ValidationRequired);
    }

    sqlx::query(
        "INSERT INTO user_preference (user_id, key, value, updated_at)
         VALUES ($1, $2, $3, now())
         ON CONFLICT (user_id, key) DO UPDATE SET
            value = EXCLUDED.value,
            updated_at = now()",
    )
    .bind(user_id)
    .bind(key)
    .bind(&value)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("user_preference set: {e}")))?;

    // Invalidate cache
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        let _: redis::RedisResult<()> =
            redis::AsyncCommands::del::<_, ()>(&mut conn, cache_key(user_id, key)).await;
    }

    Ok(value)
}

/// Delete a preference. Missing key is not an error.
pub async fn delete(state: &AppState, user_id: Uuid, key: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM user_preference WHERE user_id = $1 AND key = $2")
        .bind(user_id)
        .bind(key)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("user_preference delete: {e}")))?;

    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        let _: redis::RedisResult<()> =
            redis::AsyncCommands::del::<_, ()>(&mut conn, cache_key(user_id, key)).await;
    }
    Ok(())
}

/// Currently allowed preference-key allowlist (prevents dirty data). If we
/// later want to relax this, switch to a set-based validator.
pub fn is_allowed_key(key: &str) -> bool {
    matches!(
        key,
        "watchlist.columns"
            | "watchlist.view"
            | "watchlist.columns.v2"
            | "watchlist.columns.v3"
            | "watchlist.groups_in_nav"
            // 复盘提示词自定义（services::recap::PROMPT_PREF_KEY）
            | "recap.prompt"
            // 策略池的勾选 = 扫描范围（pages/Strategies.tsx）
            | "strategy.pool"
    )
}

// ─── Unit tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_allowed_key_accepts_known_keys() {
        assert!(is_allowed_key("watchlist.columns"));
        assert!(is_allowed_key("watchlist.view"));
        assert!(is_allowed_key("watchlist.columns.v2"));
        assert!(is_allowed_key("watchlist.columns.v3"));
        assert!(is_allowed_key("watchlist.groups_in_nav"));
        assert!(is_allowed_key("recap.prompt"));
        assert!(is_allowed_key("strategy.pool"));
    }

    #[test]
    fn is_allowed_key_rejects_unknown() {
        assert!(!is_allowed_key(""));
        assert!(!is_allowed_key("malicious.key"));
        assert!(!is_allowed_key("ai_config"));
    }

    #[test]
    fn cache_key_per_user_scoped() {
        let u1 = Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap();
        let u2 = Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap();
        assert_ne!(
            cache_key(u1, "watchlist.columns"),
            cache_key(u2, "watchlist.columns")
        );
        assert_eq!(
            cache_key(u1, "watchlist.columns"),
            "user:pref:11111111-1111-1111-1111-111111111111:watchlist.columns"
        );
    }
}
