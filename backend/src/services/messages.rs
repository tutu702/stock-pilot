//! Messages service — Issue #18 (SPEC §4.10).
//!
//! Read APIs (list + unread count) and write APIs (mark-read, read-all).
//! Every query is filtered by `user_id = current_user` — the AC §1
//! invariant. The DB has a partial index on `(user_id, is_read)` so the
//! unread count stays cheap at scale (AC §2).

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::messages::{
    MessageCategory, MessageDto, MessageListResponse, MessageRow, ReadAllResponse,
    UnreadCountResponse,
};

/// `GET /messages` — owner-scoped paginated list, `created_at DESC`.
pub async fn list_messages(
    db: &PgPool,
    user_id: Uuid,
    category: Option<MessageCategory>,
    page: u32,
    page_size: u32,
) -> AppResult<MessageListResponse> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let rows: Vec<MessageRow> = match category {
        Some(c) => sqlx::query_as(
            "SELECT id, category, title, body, link, is_read, created_at
             FROM notifications
             WHERE user_id = $1 AND category = $2
             ORDER BY created_at DESC
             LIMIT $3 OFFSET $4",
        )
        .bind(user_id)
        .bind(c.as_str())
        .bind(page_size as i64)
        .bind(offset as i64)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages list: {e}")))?,
        None => sqlx::query_as(
            "SELECT id, category, title, body, link, is_read, created_at
             FROM notifications
             WHERE user_id = $1
             ORDER BY created_at DESC
             LIMIT $2 OFFSET $3",
        )
        .bind(user_id)
        .bind(page_size as i64)
        .bind(offset as i64)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages list: {e}")))?,
    };
    let total: (i64,) = match category {
        Some(c) => sqlx::query_as(
            "SELECT COUNT(*)::bigint FROM notifications WHERE user_id = $1 AND category = $2",
        )
        .bind(user_id)
        .bind(c.as_str())
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages count: {e}")))?,
        None => sqlx::query_as("SELECT COUNT(*)::bigint FROM notifications WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("messages count: {e}")))?,
    };
    Ok(MessageListResponse {
        items: rows.into_iter().map(Into::into).collect(),
        page,
        page_size,
        total: total.0.max(0) as u32,
    })
}

/// `GET /messages/unread-count` — cheap partial-index lookup.
pub async fn unread_count(db: &PgPool, user_id: Uuid) -> AppResult<UnreadCountResponse> {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*)::bigint FROM notifications WHERE user_id = $1 AND is_read = FALSE")
            .bind(user_id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("messages count unread: {e}")))?;
    Ok(UnreadCountResponse {
        unread: n.max(0) as u32,
    })
}

/// `PATCH /messages/:id` — owner-scoped mark-as-read. Idempotent.
pub async fn mark_read(
    db: &PgPool,
    user_id: Uuid,
    id: Uuid,
    is_read: bool,
) -> AppResult<MessageDto> {
    // Two-step so we can return 404 (or 403 in our error code) cleanly
    // when the row exists but belongs to someone else.
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM notifications WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| AppError::Internal(format!("messages owner: {e}")))?;
    let owner = owner.ok_or(AppError::ForbiddenNotOwner)?;
    if owner != user_id {
        return Err(AppError::ForbiddenNotOwner);
    }
    sqlx::query("UPDATE notifications SET is_read = $1 WHERE id = $2")
        .bind(is_read)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages patch: {e}")))?;
    let row: MessageRow = sqlx::query_as(
        "SELECT id, category, title, body, link, is_read, created_at FROM notifications WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("messages re-select: {e}")))?;
    Ok(row.into())
}

/// `POST /messages/read-all` — owner-scoped. Returns the count of
/// rows that flipped from unread → read. AC §3: rows belonging to
/// other users are never touched.
pub async fn read_all(
    db: &PgPool,
    user_id: Uuid,
    category: Option<MessageCategory>,
) -> AppResult<ReadAllResponse> {
    let res = match category {
        Some(c) => sqlx::query(
            "UPDATE notifications SET is_read = TRUE
             WHERE user_id = $1 AND category = $2 AND is_read = FALSE",
        )
        .bind(user_id)
        .bind(c.as_str())
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages read-all: {e}")))?,
        None => sqlx::query(
            "UPDATE notifications SET is_read = TRUE
             WHERE user_id = $1 AND is_read = FALSE",
        )
        .bind(user_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("messages read-all: {e}")))?,
    };
    Ok(ReadAllResponse {
        updated: res.rows_affected() as u32,
    })
}

// ============================================================================
// Insert helper — used by `services::backtest::post_notification` and
// (eventually) the price-alert worker.
// ============================================================================

/// Insert a notification row. Errors are logged + swallowed at the
/// caller — a failed notification must not block the producer.
pub async fn insert_notification(
    db: &PgPool,
    user_id: Uuid,
    category: MessageCategory,
    title: &str,
    body: Option<&str>,
    link: Option<&str>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO notifications (user_id, category, title, body, link)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user_id)
    .bind(category.as_str())
    .bind(title)
    .bind(body)
    .bind(link)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("messages insert: {e}")))?;
    Ok(())
}

// ============================================================================
// Tests — pure logic only.
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_round_trip() {
        for c in [
            MessageCategory::PriceAlert,
            MessageCategory::BacktestDone,
            MessageCategory::SystemError,
            MessageCategory::NewsHit,
        ] {
            assert_eq!(MessageCategory::from_str(c.as_str()).unwrap(), c);
        }
        assert!(MessageCategory::from_str("bogus").is_err());
    }

    #[test]
    fn category_as_str_matches_db_check() {
        // The CHECK constraint values must match our `as_str` output
        // byte-for-byte so route filters and DB-side filters agree.
        assert_eq!(MessageCategory::PriceAlert.as_str(), "price_alert");
        assert_eq!(MessageCategory::BacktestDone.as_str(), "backtest_done");
        assert_eq!(MessageCategory::SystemError.as_str(), "system_error");
        assert_eq!(MessageCategory::NewsHit.as_str(), "news_hit");
    }
}