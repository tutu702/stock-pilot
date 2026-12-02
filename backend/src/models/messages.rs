//! Messages domain types — Issue #18 (SPEC §4.10).
//!
//! The DB table is `notifications` (see `init_db.sql`) but the wire
//! shape and route surface use the SPEC §4.10 term `messages`. The
//! service layer handles the rename so call-sites stay readable.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

// ============================================================================
// Category enum — mirrors the `category` CHECK constraint.
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum MessageCategory {
    PriceAlert,
    BacktestDone,
    SystemError,
    NewsHit,
}

impl MessageCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PriceAlert => "price_alert",
            Self::BacktestDone => "backtest_done",
            Self::SystemError => "system_error",
            Self::NewsHit => "news_hit",
        }
    }

    pub fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "price_alert" => Ok(Self::PriceAlert),
            "backtest_done" => Ok(Self::BacktestDone),
            "system_error" => Ok(Self::SystemError),
            "news_hit" => Ok(Self::NewsHit),
            other => Err(AppError::ValidationRequired),
        }
    }
}

// ============================================================================
// DB row + wire DTOs.
// ============================================================================

#[derive(Debug, Clone, FromRow)]
pub struct MessageRow {
    pub id: Uuid,
    pub category: String,
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    pub is_read: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageDto {
    pub id: Uuid,
    pub category: MessageCategory,
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    pub is_read: bool,
    pub created_at: DateTime<Utc>,
}

impl From<MessageRow> for MessageDto {
    fn from(r: MessageRow) -> Self {
        Self {
            id: r.id,
            category: MessageCategory::from_str(&r.category)
                .unwrap_or(MessageCategory::SystemError),
            title: r.title,
            body: r.body,
            link: r.link,
            is_read: r.is_read,
            created_at: r.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageListResponse {
    pub items: Vec<MessageDto>,
    pub page: u32,
    pub page_size: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PatchMessageRequest {
    pub is_read: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReadAllRequest {
    #[serde(default)]
    pub category: Option<MessageCategory>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnreadCountResponse {
    pub unread: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadAllResponse {
    pub updated: u32,
}
