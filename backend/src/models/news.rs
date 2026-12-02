//! News domain types — Issue #17 (SPEC §4.10).
//!
//! Wire shapes mirror SPEC §4.10 exactly. The frontend consumes
//! `NewsItemDto` directly off the list endpoint and deep-links via
//! `linked_codes[]` to `/stocks/:code`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

// ============================================================================
// Category enum — mirrors the `category` CHECK constraint on `news`.
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum NewsCategory {
    Flash,
    Almanac,
    Report,
}

impl NewsCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Almanac => "almanac",
            Self::Report => "report",
        }
    }

    pub fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "flash" => Ok(Self::Flash),
            "almanac" => Ok(Self::Almanac),
            "report" => Ok(Self::Report),
            other => Err(AppError::ValidationRequired),
        }
    }
}

// ============================================================================
// DB row types
// ============================================================================

#[derive(Debug, Clone, FromRow)]
pub struct NewsRow {
    pub id: Uuid,
    pub category: String,
    pub title: String,
    pub body: Option<String>,
    pub source: Option<String>,
    pub url: Option<String>,
    pub linked_codes: Vec<String>,
    pub published_at: DateTime<Utc>,
    pub ingested_at: DateTime<Utc>,
}

// ============================================================================
// Wire DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct NewsItemDto {
    pub id: Uuid,
    pub title: String,
    pub summary: Option<String>,
    pub source: Option<String>,
    pub url: Option<String>,
    pub category: NewsCategory,
    pub published_at: DateTime<Utc>,
    pub linked_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewsDetailDto {
    #[serde(flatten)]
    pub item: NewsItemDto,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewsListResponse {
    pub items: Vec<NewsItemDto>,
    pub page: u32,
    pub page_size: u32,
    pub total: u32,
}

// Subscriptions ---------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct NewsSubscriptionDto {
    pub id: Uuid,
    pub keyword: String,
    pub categories: Vec<NewsCategory>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubscriptionListResponse {
    pub items: Vec<NewsSubscriptionDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSubscriptionRequest {
    pub keyword: String,
    #[serde(default)]
    pub categories: Vec<NewsCategory>,
}

impl CreateSubscriptionRequest {
    /// SPEC §4.10 validation. Keyword length 1..=20 chars (matches FE);
    /// categories, if provided, are deduplicated.
    pub fn validate(&self) -> AppResult<ValidatedSubscription> {
        let k = self.keyword.trim();
        let n = k.chars().count();
        if !(1..=20).contains(&n) {
            return Err(AppError::ValidationRequired);
        }
        let cats: Vec<NewsCategory> = self
            .categories
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(ValidatedSubscription {
            keyword: k.to_string(),
            categories: cats,
        })
    }
}

pub struct ValidatedSubscription {
    pub keyword: String,
    pub categories: Vec<NewsCategory>,
}

// ============================================================================
// Ingestion payload — used by `bin/ingest_news` and the dev fixture loader.
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct IngestItem {
    pub category: NewsCategory,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub linked_codes: Vec<String>,
    pub published_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IngestPayload {
    pub items: Vec<IngestItem>,
}
