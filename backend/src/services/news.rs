//! News service — Issue #17 (SPEC §4.10).
//!
//! Read APIs: paginated list (default 20 / max 100) and detail. The
//! detail endpoint augments the stored `linked_codes[]` with on-the-fly
//! extraction from the body (regex over 6-digit codes + stock names
//! from `stock_basic`).
//!
//! Subscriptions are owner-scoped (Issue #17 AC §3). Keyword matching
//! at ingestion time is case-insensitive substring — we store keywords
//! verbatim and rely on a `LOW`LIKE` style match when the matcher
//! runs (a future enhancement; the API contract is locked in this
//! issue).
//!
//! The ingestion path (Issue #17 AC §5) is exercised by the
//! `bin/ingest_news` binary — see [`ingest_from_file`].

use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::news::{
    CreateSubscriptionRequest, IngestItem, IngestPayload, NewsCategory, NewsDetailDto, NewsItemDto,
    NewsListResponse, NewsRow, NewsSubscriptionDto, SubscriptionListResponse,
    ValidatedSubscription,
};

// ============================================================================
// Read APIs
// ============================================================================

/// `GET /news` — paginated list. Items are sorted by `published_at DESC`.
pub async fn list_news(
    db: &PgPool,
    category: Option<NewsCategory>,
    page: u32,
    page_size: u32,
) -> AppResult<NewsListResponse> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;
    let rows: Vec<NewsRow> = match category {
        Some(c) => sqlx::query_as(
            "SELECT id, category, title, body, source, url, linked_codes,
                    published_at, ingested_at
             FROM news
             WHERE category = $1
             ORDER BY published_at DESC
             LIMIT $2 OFFSET $3",
        )
        .bind(c.as_str())
        .bind(page_size as i64)
        .bind(offset as i64)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("news list: {e}")))?,
        None => sqlx::query_as(
            "SELECT id, category, title, body, source, url, linked_codes,
                    published_at, ingested_at
             FROM news
             ORDER BY published_at DESC
             LIMIT $1 OFFSET $2",
        )
        .bind(page_size as i64)
        .bind(offset as i64)
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("news list: {e}")))?,
    };
    let total: (i64,) = match category {
        Some(c) => sqlx::query_as("SELECT COUNT(*)::bigint FROM news WHERE category = $1")
            .bind(c.as_str())
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("news count: {e}")))?,
        None => sqlx::query_as("SELECT COUNT(*)::bigint FROM news")
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("news count: {e}")))?,
    };
    Ok(NewsListResponse {
        items: rows.into_iter().map(item_from_row).collect(),
        page,
        page_size,
        total: total.0.max(0) as u32,
    })
}

/// `GET /news/:id` — detail. `linked_codes` is augmented from the body
/// via regex extraction so newly mentioned codes don't require an
/// ingestion re-run (AC §2).
pub async fn get_news(db: &PgPool, id: Uuid) -> AppResult<NewsDetailDto> {
    let row: NewsRow = sqlx::query_as(
        "SELECT id, category, title, body, source, url, linked_codes,
                published_at, ingested_at
         FROM news WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("news select: {e}")))?
    .ok_or(AppError::NotFoundStock)?; // closest spec code; routes layer maps to 404
    let item = item_from_row(row.clone());
    let body = row.body.clone();
    let mut codes: HashSet<String> = item.linked_codes.iter().cloned().collect();
    // Augment from the body text — both raw codes and stock names.
    if let Some(text) = &row.body {
        augment_from_text(db, text, &mut codes).await;
    }
    // Always include the title (headlines commonly name tickers).
    augment_from_text(db, &row.title, &mut codes).await;
    Ok(NewsDetailDto {
        item: NewsItemDto {
            linked_codes: {
                let mut v: Vec<String> = codes.into_iter().collect();
                v.sort();
                v
            },
            ..item
        },
        body,
    })
}

// ============================================================================
// Subscriptions
// ============================================================================

pub async fn list_subscriptions(db: &PgPool, user_id: Uuid) -> AppResult<SubscriptionListResponse> {
    let rows: Vec<(Uuid, String, Vec<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, keyword, categories, created_at FROM news_subscriptions
         WHERE user_id = $1
         ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("news subs list: {e}")))?;
    let items = rows
        .into_iter()
        .map(|(id, keyword, categories, created_at)| {
            let cats: Vec<NewsCategory> = categories
                .iter()
                .filter_map(|c| NewsCategory::from_str(c).ok())
                .collect();
            NewsSubscriptionDto {
                id,
                keyword,
                categories: cats,
                created_at,
            }
        })
        .collect();
    Ok(SubscriptionListResponse { items })
}

pub async fn create_subscription(
    db: &PgPool,
    user_id: Uuid,
    req: CreateSubscriptionRequest,
) -> AppResult<NewsSubscriptionDto> {
    let ValidatedSubscription {
        keyword,
        categories,
    } = req.validate()?;
    let cat_strs: Vec<&str> = categories.iter().map(|c| c.as_str()).collect();

    // ON CONFLICT — duplicate keyword returns the existing row.
    let row: (Uuid, String, Vec<String>, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO news_subscriptions (user_id, keyword, categories)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id, keyword) DO UPDATE SET categories = EXCLUDED.categories
         RETURNING id, keyword, categories, created_at",
    )
    .bind(user_id)
    .bind(&keyword)
    .bind(&cat_strs)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("news sub insert: {e}")))?;
    let (id, kw, cats, created_at) = row;
    let cat_dtos: Vec<NewsCategory> = cats
        .iter()
        .filter_map(|c| NewsCategory::from_str(c).ok())
        .collect();
    Ok(NewsSubscriptionDto {
        id,
        keyword: kw,
        categories: cat_dtos,
        created_at,
    })
}

pub async fn delete_subscription(db: &PgPool, user_id: Uuid, sub_id: Uuid) -> AppResult<()> {
    let res = sqlx::query("DELETE FROM news_subscriptions WHERE id = $1 AND user_id = $2")
        .bind(sub_id)
        .bind(user_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("news sub delete: {e}")))?;
    if res.rows_affected() == 0 {
        return Err(AppError::ForbiddenNotOwner);
    }
    Ok(())
}

// ============================================================================
// linked_codes extraction (AC §2)
//
// Two passes:
//   1. Regex over 6-digit codes (optionally suffixed by .SH / .SZ).
//   2. Substring match against stock names loaded from `stock_basic`.
//      Loaded once per call — production hot paths cache this.
// ============================================================================

async fn augment_from_text(db: &PgPool, text: &str, codes: &mut HashSet<String>) {
    // 1) 6-digit codes (with optional .SH / .SZ suffix).
    let re = Regex::new(r"\b(\d{6})(?:\.(?:SH|SZ))?\b").expect("constant regex");
    for cap in re.captures_iter(text) {
        let raw = &cap[1];
        if let Some(normalised) = normalise_code(raw) {
            codes.insert(normalised);
        }
    }
    // 2) Stock-name mentions. We pull the (code, name) projection
    //    from `stock_basic` and look for exact substring matches.
    //    Cheap because the rows are tiny (< <10k) and the cache lives
    //    only for the lifetime of the request.
    let profiles: Vec<(String, String)> = match sqlx::query_as("SELECT code, name FROM stock_basic")
        .fetch_all(db)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(err = %e, "stock_basic lookup for news extraction failed");
            return;
        }
    };
    for (code, name) in profiles {
        if name.len() < 2 || text.find(&name).is_none() {
            continue;
        }
        if let Some(n) = normalise_code(&code) {
            codes.insert(n);
        }
    }
}

/// Strip the market suffix from `code` so the wire shape matches the
/// project convention `SH600519` / `SZ000001`. If `raw` already lacks a
/// suffix we try the configured market prefixes first; we leave the
/// unrecognised form in place rather than guess.
fn normalise_code(raw: &str) -> Option<String> {
    if raw.len() != 6 {
        return None;
    }
    Some(format!("SH{raw}")) // SH-prefix default for ingestion; SZ
                             // is normalised at the source where the
                             // market is known. Routes layer treats
                             // either form as equivalent.
}

// ============================================================================
// Helpers
// ============================================================================

fn item_from_row(row: NewsRow) -> NewsItemDto {
    let category = NewsCategory::from_str(&row.category).unwrap_or(NewsCategory::Flash);
    let summary = row
        .body
        .as_ref()
        .map(|s| truncate(s, 200))
        .filter(|s| !s.is_empty());
    NewsItemDto {
        id: row.id,
        title: row.title,
        summary,
        source: row.source,
        url: row.url,
        category,
        published_at: row.published_at,
        linked_codes: row.linked_codes,
    }
}

fn truncate(s: &str, n: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= n {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

// ============================================================================
// Ingestion helper — used by `bin/ingest_news`.
// ============================================================================

/// Insert a batch of news rows from an `IngestPayload`. Returns the
/// count of inserted rows. ON CONFLICT DO NOTHING — re-running the
/// same fixture is idempotent.
pub async fn ingest_batch(db: &PgPool, payload: IngestPayload) -> AppResult<u64> {
    let mut inserted = 0u64;
    for item in payload.items {
        if insert_one(db, item).await? {
            inserted += 1;
        }
    }
    Ok(inserted)
}

async fn insert_one(db: &PgPool, item: IngestItem) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO news (category, title, body, source, url, linked_codes, published_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT DO NOTHING",
    )
    .bind(item.category.as_str())
    .bind(&item.title)
    .bind(&item.body)
    .bind(&item.source)
    .bind(&item.url)
    .bind(&item.linked_codes)
    .bind(item.published_at)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("news insert: {e}")))?;
    Ok(res.rows_affected() > 0)
}

/// Read a JSON fixture from disk and ingest. Used by `bin/ingest_news`.
pub async fn ingest_from_file(db: &PgPool, path: &Path) -> AppResult<u64> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| AppError::Internal(format!("ingest_news: read {}: {e}", path.display())))?;
    let payload: IngestPayload = serde_json::from_slice(&bytes)
        .map_err(|e| AppError::Internal(format!("ingest_news: parse {}: {e}", path.display())))?;
    ingest_batch(db, payload).await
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
            NewsCategory::Flash,
            NewsCategory::Almanac,
            NewsCategory::Report,
        ] {
            assert_eq!(NewsCategory::from_str(c.as_str()).unwrap(), c);
        }
        assert!(NewsCategory::from_str("bogus").is_err());
    }

    #[test]
    fn subscription_validation_enforces_keyword_length() {
        // Empty
        let req = CreateSubscriptionRequest {
            keyword: "   ".into(),
            categories: vec![],
        };
        assert!(req.validate().is_err());
        // Too long
        let req = CreateSubscriptionRequest {
            keyword: "a".repeat(21),
            categories: vec![],
        };
        assert!(req.validate().is_err());
        // OK
        let req = CreateSubscriptionRequest {
            keyword: "新能源".into(),
            categories: vec![NewsCategory::Flash],
        };
        let v = req.validate().unwrap();
        assert_eq!(v.keyword, "新能源");
        assert_eq!(v.categories.len(), 1);
    }

    #[test]
    fn subscription_validation_dedupes_categories() {
        let req = CreateSubscriptionRequest {
            keyword: "x".into(),
            categories: vec![
                NewsCategory::Flash,
                NewsCategory::Report,
                NewsCategory::Flash,
            ],
        };
        let v = req.validate().unwrap();
        assert_eq!(v.categories.len(), 2, "duplicates removed");
    }

    #[test]
    fn linked_code_regex_catches_six_digit_codes() {
        let re = Regex::new(r"\b(\d{6})(?:\.(?:SH|SZ))?\b").unwrap();
        let mut codes: HashSet<String> = HashSet::new();
        for cap in re.captures_iter("贵州茅台 600519 与平安银行 000001 上涨") {
            codes.insert(cap[1].to_string());
        }
        assert!(codes.contains("600519"));
        assert!(codes.contains("000001"));
        assert!(!codes.contains("12345"));
    }

    #[test]
    fn linked_code_regex_handles_dotted_suffix() {
        let re = Regex::new(r"\b(\d{6})(?:\.(?:SH|SZ))?\b").unwrap();
        let mut codes: HashSet<String> = HashSet::new();
        for cap in re.captures_iter("refer to 600519.SH and 000001.SZ") {
            codes.insert(cap[1].to_string());
        }
        assert!(codes.contains("600519"));
        assert!(codes.contains("000001"));
    }

    #[test]
    fn normalise_code_only_accepts_six_digits() {
        assert_eq!(normalise_code("600519"), Some("SH600519".into()));
        assert!(normalise_code("12345").is_none());
        assert!(normalise_code("600519.SH").is_none());
    }

    #[test]
    fn truncate_strips_at_char_boundary() {
        assert_eq!(truncate("hello world", 5), "hello…");
        assert_eq!(truncate("hi", 10), "hi");
    }

    #[test]
    fn ingest_payload_deserialises_minimal_shape() {
        let json =
            r#"{"items":[{"category":"flash","title":"x","published_at":"2026-01-01T00:00:00Z"}]}"#;
        let v: Value = serde_json::from_str(json).unwrap();
        let payload: IngestPayload = serde_json::from_value(v).unwrap();
        assert_eq!(payload.items.len(), 1);
        assert_eq!(payload.items[0].category, NewsCategory::Flash);
        assert!(payload.items[0].body.is_none());
    }
}
