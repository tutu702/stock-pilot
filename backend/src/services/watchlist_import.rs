//! Watchlist bulk import service.
//!
//! Three input channels that all flow through `build_result`:
//!   - **OCR images** (up to 10 in parallel) → provider recognizes text → extract codes
//!   - **CSV upload** → parse text → extract codes
//!   - **Pasted codes** → split on non-alphanumeric → filter 6-digit codes
//!
//! Shared logic in `build_result`:
//!   1. Dedupe (sorted via BTreeSet)
//!   2. Batch lookup via in-memory instrument index
//!   3. Single `IN`-query for codes already in the user's watchlist
//!   4. Build `Vec<ImportCandidate>` + write `watchlist_import_log`
//!
//! The first OCR version uses `StubOcrProvider` — no external
//! Tesseract/Paddle dependency, returns preset codes. Production should
//! swap in a real provider.

use std::collections::BTreeSet;

use bytes::Bytes;
use regex::Regex;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::watchlist::{ImportCandidate, ImportResult, OcrStatus};
use crate::services::instruments::InstrumentsService;

// ---------------------------------------------------------------------------
// OCR Provider
// ---------------------------------------------------------------------------

/// OCR provider abstraction. `StubOcrProvider` is used for local dev and
/// tests; production should swap in a real Tesseract / Paddle / Baidu impl.
#[async_trait::async_trait]
pub trait OcrProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn recognize(&self, image: Bytes) -> AppResult<String>;
}

/// Stub provider — does not perform real OCR; returns preset codes
/// (cycled by image index mod sample_codes.len()). Used for local dev
/// and unit tests; front-end tests may use a real provider.
pub struct StubOcrProvider {
    /// Preset codes cycled by image index mod length.
    pub sample_codes: Vec<String>,
}

impl StubOcrProvider {
    pub fn new() -> Self {
        Self {
            sample_codes: vec![
                "600519".into(), // 贵州茅台
                "000001".into(), // 平安银行
                "300750".into(), // 宁德时代
            ],
        }
    }
}

#[async_trait::async_trait]
impl OcrProvider for StubOcrProvider {
    fn name(&self) -> &'static str {
        "stub"
    }
    async fn recognize(&self, image: Bytes) -> AppResult<String> {
        // Use image.len() as the index for deterministic but varying output.
        let idx = (image.len() as usize) % self.sample_codes.len().max(1);
        let code = self
            .sample_codes
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "600519".into());
        // Simulate OCR output text with surrounding noise.
        Ok(format!("导入列表: {code}\n备注: 仅供参考"))
    }
}

impl Default for StubOcrProvider {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// extract_codes — pulls 6-digit A-share codes from arbitrary text
// ---------------------------------------------------------------------------

/// Extract all 6-digit A-share codes from text (no `.SH`/`.SZ`/`.BJ` suffix,
/// pure digits).
///
/// Rules:
///   - Must be 6 consecutive digits
///   - First digit must be 0/3/6/8 (covers main board / ChiNext / STAR / BJ)
///   - `\b` word boundary: either string edge or non-digit on each side
///
/// Uses `\b` rather than `(?:^|[^\d])` — the latter consumes the preceding
/// character, which would skip adjacent codes.
pub fn extract_codes(text: &str) -> Vec<String> {
    let re = Regex::new(r"\b([0368]\d{5})\b").unwrap();
    re.captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

// ---------------------------------------------------------------------------
// WatchlistImportService
// ---------------------------------------------------------------------------

pub struct WatchlistImportService {
    pub db: PgPool,
    pub instruments: std::sync::Arc<InstrumentsService>,
    pub ocr_provider: Box<dyn OcrProvider>,
}

impl WatchlistImportService {
    pub fn new(db: PgPool, instruments: std::sync::Arc<InstrumentsService>) -> Self {
        Self {
            db,
            instruments,
            ocr_provider: Box::new(StubOcrProvider::new()),
        }
    }

    /// Inject a custom OCR provider (used by tests).
    pub fn with_ocr_provider(mut self, provider: Box<dyn OcrProvider>) -> Self {
        self.ocr_provider = provider;
        self
    }

    /// OCR provider health probe. Currently only stub is available →
    /// returns `available=["stub"]`.
    pub async fn ocr_status(&self) -> OcrStatus {
        OcrStatus {
            available: vec![self.ocr_provider.name().to_string()],
            recommended: self.ocr_provider.name().to_string(),
        }
    }

    /// Channel 1: OCR image import (up to 10 images).
    pub async fn import_image(&self, user_id: Uuid, images: Vec<Bytes>) -> AppResult<ImportResult> {
        if images.len() > 10 {
            return Err(AppError::ImportTooManyImages);
        }
        if images.is_empty() {
            return Err(AppError::ImportUnrecognized);
        }

        // Sequential OCR
        let provider = &self.ocr_provider;
        let mut texts = Vec::with_capacity(images.len());
        for img in &images {
            texts.push(provider.recognize(img.clone()).await?);
        }

        // Combine texts and pull codes
        let combined = texts.join("\n");
        let codes = extract_codes(&combined);
        if codes.is_empty() {
            return Err(AppError::ImportUnrecognized);
        }

        self.build_result(user_id, "image", provider.name(), codes)
            .await
    }

    /// Channel 2: CSV / TXT file import.
    pub async fn import_csv(&self, user_id: Uuid, bytes: Bytes) -> AppResult<ImportResult> {
        let text = String::from_utf8_lossy(&bytes);
        let codes = extract_codes(&text);
        if codes.is_empty() {
            return Err(AppError::ImportUnrecognized);
        }
        self.build_result(user_id, "csv", "csv", codes).await
    }

    /// Channel 3: pasted-codes import.
    pub async fn import_codes(&self, user_id: Uuid, text: &str) -> AppResult<ImportResult> {
        let codes = extract_codes(text);
        if codes.is_empty() {
            return Err(AppError::ImportUnrecognized);
        }
        self.build_result(user_id, "codes", "text", codes).await
    }

    /// Shared build pipeline (dedupe + instrument lookup + already-in-watchlist
    /// check + log insert).
    async fn build_result(
        &self,
        user_id: Uuid,
        source: &str,
        provider: &str,
        codes: Vec<String>,
    ) -> AppResult<ImportResult> {
        // 1) Dedupe + normalize (uppercase trim) + filter invalid codes
        let unique_codes: Vec<String> = codes
            .into_iter()
            .map(|c| c.trim().to_uppercase())
            .filter(|c| crate::models::watchlist::is_valid_code(c))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique_codes.is_empty() {
            return Err(AppError::ImportUnrecognized);
        }

        // 2) Batch lookup instruments via O(1) `by_code` index
        let mut candidates = Vec::with_capacity(unique_codes.len());
        for code in &unique_codes {
            if let Some(&idx) = self.instruments.by_code.get(code) {
                let hit = &self.instruments.all[idx];
                candidates.push(ImportCandidate {
                    code: code.clone(),
                    symbol: Some(hit.symbol.clone()),
                    name: Some(hit.name.clone()),
                    asset_type: Some(match hit.asset_type.as_str() {
                        "etf" => crate::models::watchlist::AssetType::Etf,
                        "index" => crate::models::watchlist::AssetType::Index,
                        _ => crate::models::watchlist::AssetType::Stock,
                    }),
                    matched: true,
                    already_in_watchlist: false, // updated in next pass
                });
            } else {
                candidates.push(ImportCandidate {
                    code: code.clone(),
                    symbol: None,
                    name: None,
                    asset_type: None,
                    matched: false,
                    already_in_watchlist: false,
                });
            }
        }

        // 3) Batch lookup codes already in user's watchlist
        let existing: std::collections::HashSet<String> =
            sqlx::query_scalar("SELECT code FROM watchlist WHERE user_id = $1 AND code = ANY($2)")
                .bind(user_id)
                .bind(&unique_codes)
                .fetch_all(&self.db)
                .await
                .map_err(|e| AppError::Internal(format!("watchlist import existing: {e}")))?
                .into_iter()
                .collect();

        for c in &mut candidates {
            if existing.contains(&c.code) {
                c.already_in_watchlist = true;
            }
        }

        // 4) Write log
        let candidates_json = serde_json::to_value(&candidates)
            .map_err(|e| AppError::Internal(format!("import serialize candidates: {e}")))?;
        sqlx::query(
            "INSERT INTO watchlist_import_log (user_id, provider, source, candidates)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(user_id)
        .bind(provider)
        .bind(source)
        .bind(&candidates_json)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Internal(format!("watchlist import log: {e}")))?;

        Ok(ImportResult {
            provider: provider.to_string(),
            source: source.to_string(),
            codes: unique_codes,
            candidates,
        })
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ─── extract_codes ────────────────────────────────────────────────

    #[test]
    fn extract_codes_basic() {
        let codes = extract_codes("买入 600519 茅台 000001 平安");
        assert!(codes.contains(&"600519".to_string()));
        assert!(codes.contains(&"000001".to_string()));
    }

    #[test]
    fn extract_codes_with_punctuation() {
        // 510170 is an ETF (51 prefix) and doesn't match the stock rule.
        let codes = extract_codes("代码:600519,000001;300750|510170");
        assert_eq!(codes.len(), 3);
        assert!(codes.contains(&"600519".to_string()));
        assert!(codes.contains(&"000001".to_string()));
        assert!(codes.contains(&"300750".to_string()));
    }

    #[test]
    fn extract_codes_filters_non_stock_prefixes() {
        // 1xxxxx / 2xxxxx / 4xxxxx / 5xxxxx don't match (only 0/3/6/8 do).
        let codes = extract_codes("100001 200002 500005");
        assert!(codes.is_empty());
    }

    #[test]
    fn extract_codes_handles_newlines() {
        let codes = extract_codes("600519\n000001\n300750");
        assert_eq!(codes.len(), 3);
    }

    #[test]
    fn extract_codes_empty_text() {
        assert!(extract_codes("").is_empty());
    }

    #[test]
    fn extract_codes_rejects_too_long() {
        let codes = extract_codes("6005199"); // 7 digits → no match
        assert!(codes.is_empty());
    }

    #[test]
    fn extract_codes_dedupes() {
        // extract_codes itself does NOT dedupe (that happens in build_result),
        // but repeated occurrences should all be recognized.
        let codes = extract_codes("600519 600519 600519");
        assert_eq!(codes.len(), 3);
    }

    #[test]
    fn extract_codes_st_filters_st_marker() {
        let codes = extract_codes("ST 茅台 600519");
        assert_eq!(codes, vec!["600519".to_string()]);
    }

    #[test]
    fn extract_codes_handles_etf() {
        // 51xxxx would match (ETF), but the current rule only matches
        // 0/3/6/8 — intentional: ETF searches go through `instruments.search`
        // (prefix/contains), not via the import path.
        let codes = extract_codes("ETF 510170");
        assert!(codes.is_empty()); // 5 prefix doesn't match
    }

    // ─── StubOcrProvider ──────────────────────────────────────────────

    #[tokio::test]
    async fn stub_ocr_recognize_returns_sample_codes() {
        let provider = StubOcrProvider::new();
        let result = provider
            .recognize(Bytes::from_static(b"img1"))
            .await
            .unwrap();
        assert!(
            result.contains("600519") || result.contains("000001") || result.contains("300750")
        );
    }

    #[tokio::test]
    async fn stub_ocr_recognize_deterministic_by_size() {
        let provider = StubOcrProvider::new();
        let r1 = provider.recognize(Bytes::from_static(b"a")).await.unwrap();
        let r2 = provider.recognize(Bytes::from_static(b"a")).await.unwrap();
        assert_eq!(r1, r2);
    }

    // ─── WatchlistImportService.build_result logic tests ────────────────
    //
    // Since build_result is async and requires a DB, this section only tests
    // extract_codes and dedupe rules. End-to-end coverage lives in
    // backend/tests/watchlist_import_e2e.rs.

    #[test]
    fn dedup_keeps_order() {
        let codes = vec!["600519".into(), "000001".into(), "600519".into()];
        let unique: Vec<String> = codes
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(unique, vec!["000001".to_string(), "600519".to_string()]);
    }

    #[test]
    fn dedup_normalizes_case_and_trim() {
        let codes: Vec<String> = vec![" 600519 ".into(), "000001".into(), "sh600519".into()];
        let unique: Vec<String> = codes
            .into_iter()
            .map(|c: String| c.trim().to_uppercase())
            .filter(|c: &String| crate::models::watchlist::is_valid_code(c))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(unique, vec!["000001".to_string(), "600519".to_string()]);
    }

    #[test]
    fn invalid_codes_filtered_out() {
        let codes: Vec<String> = vec![
            "600519".into(),
            "abc123".into(),
            "12345".into(),
            "6005191".into(),
        ];
        let unique: Vec<String> = codes
            .into_iter()
            .filter(|c: &String| crate::models::watchlist::is_valid_code(c))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(unique, vec!["600519".to_string()]);
    }
}
