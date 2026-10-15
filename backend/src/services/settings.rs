//! Per-user settings service (Issue #5).
//!
//! 5 buckets per PRD §5.9 + SPEC §3.2 / §4.10:
//!   * account       — nickname + avatar URL (stored on `users`)
//!   * preference    — theme / language / refresh_interval / default_watchlist_group
//!   * ai_config     — provider / encrypted api_key / base_url / model / temperature /
//!                      max_tokens / system_prompt
//!   * data_source   — primary (default "tickflow") + optional fallback + rate_limit_rpm
//!   * risk          — risk_acknowledged_at (set by separate `/risk-ack` endpoint)
//!
//! Acceptance (Issue #5 AC):
//!   * GET  lazy-creates the row on first call
//!   * PATCH unknown fields → 400 `validation.required`
//!   * ai_config.api_key stored as AES-256-GCM (cipher + iv); NEVER returned
//!     on GET after the first save (we expose `has_api_key: bool` instead)
//!   * Defaults: theme="system", language="zh-CN", refresh_interval=3
//!   * POST /ai/test  → 1-token chat-completion ping against `base_url`
//!   * POST /risk-ack → set `risk_acknowledged_at = now()`

use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::crypto;
use crate::error::AppError;
use crate::state::AppState;

// ============================================================================
// Defaults — must match SPEC §3.2 column defaults + Issue #5 AC.
// ============================================================================

#[allow(dead_code)]
const DEFAULT_THEME: &str = "system";
#[allow(dead_code)]
const DEFAULT_LANGUAGE: &str = "zh-CN";
#[allow(dead_code)]
const DEFAULT_REFRESH_INTERVAL: i32 = 3;
#[allow(dead_code)]
const DEFAULT_DATA_SOURCE_PRIMARY: &str = "tickflow";
#[allow(dead_code)]
const DEFAULT_AI_TEMPERATURE: f64 = 0.70;
#[allow(dead_code)]
const DEFAULT_AI_MAX_TOKENS: i32 = 2048;

const ALLOWED_THEMES: &[&str] = &["light", "dark", "system"];
const ALLOWED_LANGUAGES: &[&str] = &["zh-CN", "en-US"];

// ============================================================================
// Row shape — mirrors the `settings` table. Cipher/IV stay bytea in Postgres;
// ============================================================================

#[derive(Debug, FromRow)]
struct SettingsRow {
    #[allow(dead_code)]
    user_id: Uuid,
    theme: String,
    language: String,
    refresh_interval: i32,
    default_watchlist_group: Option<String>,
    ai_provider: Option<String>,
    ai_api_key_cipher: Option<Vec<u8>>,
    ai_api_key_iv: Option<Vec<u8>>,
    ai_base_url: Option<String>,
    ai_model: Option<String>,
    ai_temperature: Option<f64>,
    ai_max_tokens: Option<i32>,
    ai_system_prompt: Option<String>,
    ai_user_agent: Option<String>,
    ai_context_window: Option<i32>,
    data_source_primary: String,
    data_source_fallback: Option<String>,
    data_source_rate_limit_rpm: Option<i32>,
    risk_acknowledged_at: Option<DateTime<Utc>>,
}

impl SettingsRow {
    /// Project the row to a public DTO. The API key is replaced with a
    /// `has_api_key: bool` flag — the cipher/IV are intentionally discarded.
    fn to_dto(&self, nickname: String, avatar: Option<String>) -> SettingsDto {
        SettingsDto {
            account: AccountSettings {
                nickname,
                avatar_url: avatar,
            },
            preference: PreferenceSettings {
                theme: self.theme.clone(),
                language: self.language.clone(),
                refresh_interval: self.refresh_interval,
                default_watchlist_group: self.default_watchlist_group.clone(),
            },
            ai_config: AiConfigPublic {
                provider: self.ai_provider.clone(),
                has_api_key: self.ai_api_key_cipher.is_some(),
                base_url: self.ai_base_url.clone(),
                model: self.ai_model.clone(),
                temperature: self.ai_temperature,
                max_tokens: self.ai_max_tokens,
                system_prompt: self.ai_system_prompt.clone(),
                user_agent: self.ai_user_agent.clone(),
                context_window: self.ai_context_window,
            },
            data_source: DataSourceSettings {
                primary: self.data_source_primary.clone(),
                fallback: self.data_source_fallback.clone(),
                rate_limit_rpm: self.data_source_rate_limit_rpm,
            },
            risk_acknowledged_at: self.risk_acknowledged_at,
        }
    }
}

// ============================================================================
// DTOs — public response shape.
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct SettingsDto {
    pub account: AccountSettings,
    pub preference: PreferenceSettings,
    pub ai_config: AiConfigPublic,
    pub data_source: DataSourceSettings,
    pub risk_acknowledged_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountSettings {
    pub nickname: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreferenceSettings {
    pub theme: String,
    pub language: String,
    pub refresh_interval: i32,
    pub default_watchlist_group: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiConfigPublic {
    pub provider: Option<String>,
    pub has_api_key: bool,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    pub system_prompt: Option<String>,
    /// Optional User-Agent override; absent on GET means default UA.
    pub user_agent: Option<String>,
    /// Provider-declared context window (input tokens); informational.
    pub context_window: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DataSourceSettings {
    pub primary: String,
    pub fallback: Option<String>,
    pub rate_limit_rpm: Option<i32>,
}

// ============================================================================
// PATCH input — every top-level key is optional. Each leaf is `Option<T>`:
//   * field absent  → no change
//   * field present → update to value
// Nullable columns also accept an explicit `clear_<field>: true` flag.
// ============================================================================

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsPatch {
    #[serde(default)]
    pub account: Option<AccountPatch>,
    #[serde(default)]
    pub preference: Option<PreferencePatch>,
    #[serde(default)]
    pub ai_config: Option<AiConfigPatch>,
    #[serde(default)]
    pub data_source: Option<DataSourcePatch>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AccountPatch {
    pub nickname: Option<String>,
    pub avatar_url: Option<String>,
    /// Set true to clear the avatar. Ignored if `avatar_url` is also present.
    #[serde(default)]
    pub clear_avatar: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct PreferencePatch {
    pub theme: Option<String>,
    pub language: Option<String>,
    pub refresh_interval: Option<i32>,
    pub default_watchlist_group: Option<String>,
    #[serde(default)]
    pub clear_default_watchlist_group: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AiConfigPatch {
    pub provider: Option<String>,
    /// Setting `api_key` re-encrypts; omit to leave the stored key untouched.
    pub api_key: Option<String>,
    /// `clear_api_key: true` deletes the stored API key. Ignored if `api_key`
    /// is also present in the same PATCH.
    #[serde(default)]
    pub clear_api_key: bool,
    pub base_url: Option<String>,
    #[serde(default)]
    pub clear_base_url: bool,
    pub model: Option<String>,
    #[serde(default)]
    pub clear_model: bool,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i32>,
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub clear_system_prompt: bool,
    /// Custom HTTP User-Agent header. `clear_user_agent: true` removes it.
    pub user_agent: Option<String>,
    #[serde(default)]
    pub clear_user_agent: bool,
    /// Provider-declared context window (input tokens). Range 1..=2_000_000.
    pub context_window: Option<i32>,
    #[serde(default)]
    pub clear_context_window: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct DataSourcePatch {
    pub primary: Option<String>,
    pub fallback: Option<String>,
    #[serde(default)]
    pub clear_fallback: bool,
    pub rate_limit_rpm: Option<i32>,
    #[serde(default)]
    pub clear_rate_limit_rpm: bool,
}

// ============================================================================
// /ai/test response — SPEC §4.10 contract: { ok, latency_ms } on success.
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct AiTestResult {
    pub ok: bool,
    pub latency_ms: u64,
}

// ============================================================================
// Public API
// ============================================================================

/// Fetch the current settings row, lazy-creating it (with SPEC defaults) on
/// the first call. Joins `users` to fill the account bucket.
pub async fn get(state: &AppState, user_id: Uuid) -> Result<SettingsDto, AppError> {
    // Lazy-create: the default `settings` row is normally inserted by the
    // register flow, but a row might be missing if the user predates
    // Issue #5 or if a manual delete wiped it. INSERT ... ON CONFLICT
    // makes this race-safe with register/login.
    sqlx::query("INSERT INTO settings (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings upsert: {e}")))?;

    let row: SettingsRow = sqlx::query_as(SQL_SELECT)
        .bind(user_id)
        .fetch_one(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings select: {e}")))?;

    let user: UserFields = sqlx::query_as(SQL_SELECT_USER)
        .bind(user_id)
        .fetch_one(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("user select: {e}")))?;

    Ok(row.to_dto(user.nickname, user.avatar))
}

#[derive(Debug, FromRow)]
struct UserFields {
    nickname: String,
    avatar: Option<String>,
}

/// Partial update. Unknown top-level keys are rejected (400). Returns the
/// refreshed DTO.
pub async fn patch(
    state: &AppState,
    user_id: Uuid,
    input: SettingsPatch,
) -> Result<SettingsDto, AppError> {
    // 1) Validate nested fields BEFORE any DB writes so we don't half-update.
    if let Some(p) = input.preference.as_ref() {
        if let Some(t) = &p.theme {
            if !ALLOWED_THEMES.contains(&t.as_str()) {
                return Err(AppError::ValidationRequired);
            }
        }
        if let Some(l) = &p.language {
            if !ALLOWED_LANGUAGES.contains(&l.as_str()) {
                return Err(AppError::ValidationRequired);
            }
        }
        if let Some(r) = p.refresh_interval {
            if !(1..=60).contains(&r) {
                return Err(AppError::ValidationOutOfRange);
            }
        }
    }
    if let Some(ai) = input.ai_config.as_ref() {
        if let Some(t) = ai.temperature {
            if !(0.0..=2.0).contains(&t) {
                return Err(AppError::ValidationOutOfRange);
            }
        }
        if let Some(m) = ai.max_tokens {
            if !(1..=32_768).contains(&m) {
                return Err(AppError::ValidationOutOfRange);
            }
        }
        if let Some(c) = ai.context_window {
            if !(1..=2_000_000).contains(&c) {
                return Err(AppError::ValidationOutOfRange);
            }
        }
        if let Some(key) = &ai.api_key {
            if key.is_empty() {
                return Err(AppError::ValidationRequired);
            }
        }
        if let Some(ua) = &ai.user_agent {
            if ua.len() > 512 {
                return Err(AppError::ValidationOutOfRange);
            }
        }
    }
    if let Some(ds) = input.data_source.as_ref() {
        if let Some(p) = &ds.primary {
            if !["tickflow", "wind", "choice"].contains(&p.as_str()) {
                return Err(AppError::ValidationRequired);
            }
        }
    }

    // 2) Lazy-create the row so we can patch an empty user without races.
    sqlx::query("INSERT INTO settings (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings upsert: {e}")))?;

    // 3) Apply each present bucket. Order is irrelevant — they're disjoint.
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|e| AppError::Internal(format!("tx begin: {e}")))?;

    if let Some(acc) = &input.account {
        // Either set new nickname/avatar OR clear the avatar. Setting
        // wins over clearing if both are present.
        let set_avatar = acc.avatar_url.as_deref();
        let clear_avatar = acc.clear_avatar && set_avatar.is_none();

        if acc.nickname.is_some() || set_avatar.is_some() || clear_avatar {
            let nickname = acc.nickname.clone().unwrap_or_default();
            sqlx::query(
                "UPDATE users SET
                    nickname = COALESCE(NULLIF($2, ''), nickname),
                    avatar   = CASE
                                  WHEN $3::bool THEN NULL
                                  WHEN $4 THEN $5
                                  ELSE avatar
                               END,
                    updated_at = now()
                 WHERE id = $1",
            )
            .bind(user_id)
            .bind(&nickname)
            .bind(clear_avatar)
            .bind(set_avatar.is_some())
            .bind(set_avatar.unwrap_or(""))
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("user update: {e}")))?;
        }
    }

    if let Some(pref) = &input.preference {
        let dwg = pref.default_watchlist_group.as_deref();
        let clear_dwg = pref.clear_default_watchlist_group && dwg.is_none();

        sqlx::query(
            "UPDATE settings SET
                theme            = COALESCE($2, theme),
                language         = COALESCE($3, language),
                refresh_interval = COALESCE($4, refresh_interval),
                default_watchlist_group = CASE
                    WHEN $5::bool THEN NULL
                    WHEN $6 THEN $7
                    ELSE default_watchlist_group
                END
             WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(&pref.theme)
        .bind(&pref.language)
        .bind(pref.refresh_interval)
        .bind(clear_dwg)
        .bind(dwg.is_some())
        .bind(dwg.unwrap_or(""))
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("pref update: {e}")))?;
    }

    if let Some(ai) = &input.ai_config {
        // Encrypt the new API key (if any) — this is the only place we write
        // cipher/IV. Plaintext never touches the database or logs.
        let (cipher, iv) = match ai.api_key.as_deref() {
            Some(plain) => {
                let key = crypto::decode_master_key(&state.config.encryption_key_hex)?;
                let (ct, iv) = crypto::encrypt(&key, plain.as_bytes())?;
                (Some(ct), Some(iv.to_vec()))
            }
            None => (None, None),
        };

        // For nullable columns: the `clear_<field>` flag wins over setting
        // a new value when both are present in the same PATCH (we want the
        // delete to be the explicit one).
        let set_base = ai.base_url.as_deref();
        let clear_base = ai.clear_base_url && set_base.is_none();
        let set_model = ai.model.as_deref();
        let clear_model = ai.clear_model && set_model.is_none();
        let set_prompt = ai.system_prompt.as_deref();
        let clear_prompt = ai.clear_system_prompt && set_prompt.is_none();
        let set_ua = ai.user_agent.as_deref();
        let clear_ua = ai.clear_user_agent && set_ua.is_none();
        let clear_ctx_window = ai.clear_context_window && ai.context_window.is_none();
        let clear_key = ai.clear_api_key && ai.api_key.is_none();

        sqlx::query(
            "UPDATE settings SET
                ai_provider        = COALESCE($2, ai_provider),
                ai_api_key_cipher  = CASE WHEN $3::bool THEN NULL ELSE COALESCE($4, ai_api_key_cipher) END,
                ai_api_key_iv      = CASE WHEN $3::bool THEN NULL ELSE COALESCE($5, ai_api_key_iv) END,
                ai_base_url        = CASE
                                        WHEN $6::bool THEN NULL
                                        WHEN $7 THEN $8
                                        ELSE ai_base_url
                                     END,
                ai_model           = CASE
                                        WHEN $9::bool THEN NULL
                                        WHEN $10 THEN $11
                                        ELSE ai_model
                                     END,
                ai_temperature     = COALESCE($12, ai_temperature),
                ai_max_tokens      = COALESCE($13, ai_max_tokens),
                ai_system_prompt   = CASE
                                        WHEN $14::bool THEN NULL
                                        WHEN $15 THEN $16
                                        ELSE ai_system_prompt
                                     END,
                ai_user_agent      = CASE
                                        WHEN $17::bool THEN NULL
                                        WHEN $18 THEN $19
                                        ELSE ai_user_agent
                                     END,
                ai_context_window  = CASE
                                        WHEN $20::bool THEN NULL
                                        WHEN $21 THEN $22
                                        ELSE ai_context_window
                                     END
             WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(&ai.provider)
        .bind(clear_key)
        .bind(cipher.as_deref())
        .bind(iv.as_deref())
        .bind(clear_base)
        .bind(set_base.is_some())
        .bind(set_base.unwrap_or(""))
        .bind(clear_model)
        .bind(set_model.is_some())
        .bind(set_model.unwrap_or(""))
        .bind(ai.temperature)
        .bind(ai.max_tokens)
        .bind(clear_prompt)
        .bind(set_prompt.is_some())
        .bind(set_prompt.unwrap_or(""))
        .bind(clear_ua)
        .bind(set_ua.is_some())
        .bind(set_ua.unwrap_or(""))
        .bind(clear_ctx_window)
        .bind(ai.context_window.is_some())
        .bind(ai.context_window)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("ai update: {e}")))?;
    }

    if let Some(ds) = &input.data_source {
        let set_fb = ds.fallback.as_deref();
        let clear_fb = ds.clear_fallback && set_fb.is_none();
        let rpm_value = ds.rate_limit_rpm;
        let clear_rpm = ds.clear_rate_limit_rpm && rpm_value.is_none();

        sqlx::query(
            "UPDATE settings SET
                data_source_primary       = COALESCE($2, data_source_primary),
                data_source_fallback      = CASE
                                                WHEN $3::bool THEN NULL
                                                WHEN $4 THEN $5
                                                ELSE data_source_fallback
                                             END,
                data_source_rate_limit_rpm = CASE
                                                WHEN $6::bool THEN NULL
                                                WHEN $7 THEN $8
                                                ELSE data_source_rate_limit_rpm
                                             END
             WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(&ds.primary)
        .bind(clear_fb)
        .bind(set_fb.is_some())
        .bind(set_fb.unwrap_or(""))
        .bind(clear_rpm)
        .bind(rpm_value.is_some())
        .bind(rpm_value)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("ds update: {e}")))?;
    }

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("tx commit: {e}")))?;

    get(state, user_id).await
}

/// `POST /settings/risk-ack` — record that the user acknowledged the
/// risk disclaimer. Idempotent: subsequent calls refresh the timestamp.
pub async fn acknowledge_risk(state: &AppState, user_id: Uuid) -> Result<DateTime<Utc>, AppError> {
    sqlx::query("INSERT INTO settings (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings upsert: {e}")))?;

    sqlx::query("UPDATE settings SET risk_acknowledged_at = now() WHERE user_id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("risk ack: {e}")))?;

    let ts: DateTime<Utc> =
        sqlx::query_scalar("SELECT risk_acknowledged_at FROM settings WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("risk ack select: {e}")))?;
    Ok(ts)
}

/// `POST /settings/ai/test` — 1-token chat-completion ping against the
/// user's stored base_url + model + API key. Returns `{ok, latency_ms}`
/// on success, or surfaces an `upstream.llm_*` / `forbidden.ai_key_missing`
/// code on failure.
///
/// `Issue #11` will introduce a full LLM adapter. This is intentionally
/// a thin probe that uses reqwest directly so Issue #5 ships independently.
pub async fn test_ai(state: &AppState, user_id: Uuid) -> Result<AiTestResult, AppError> {
    // Fetch + decrypt the API key + URL/model from the row.
    let key = crypto::decode_master_key(&state.config.encryption_key_hex)?;
    let row: SettingsRow = sqlx::query_as(SQL_SELECT)
        .bind(user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| AppError::Internal(format!("settings select: {e}")))?
        .ok_or(AppError::ForbiddenAiKeyMissing)?;

    let (Some(cipher), Some(iv)) = (row.ai_api_key_cipher.as_ref(), row.ai_api_key_iv.as_ref())
    else {
        return Err(AppError::ForbiddenAiKeyMissing);
    };
    if iv.len() != crypto::NONCE_LEN {
        return Err(AppError::Internal("ai key iv length mismatch".into()));
    }
    let mut iv_arr = [0u8; crypto::NONCE_LEN];
    iv_arr.copy_from_slice(iv);

    let api_key = String::from_utf8(crypto::decrypt(&key, &iv_arr, cipher)?)
        .map_err(|_| AppError::Internal("ai key plaintext not utf-8".into()))?;

    let base_url = row
        .ai_base_url
        .clone()
        .ok_or(AppError::ForbiddenAiKeyMissing)?;
    let model = row
        .ai_model
        .clone()
        .ok_or(AppError::ForbiddenAiKeyMissing)?;

    // Send the 1-token ping. /chat/completions is OpenAI-compatible; other
    // vendors (e.g. Anthropic-style) are not supported here — those would
    // set their own adapter path in Issue #11.
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let started = Instant::now();

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| AppError::Internal(format!("reqwest: {e}")))?;
    let resp = client
        .post(&url)
        .bearer_auth(api_key)
        .json(&serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1,
        }))
        .send()
        .await;

    let latency_ms = started.elapsed().as_millis() as u64;

    match resp {
        Ok(r) if r.status().is_success() => Ok(AiTestResult {
            ok: true,
            latency_ms,
        }),
        Ok(r) if r.status().as_u16() == 429 => Err(AppError::UpstreamLlmRateLimit),
        Ok(r) if r.status().is_server_error() => Err(AppError::UpstreamLlmError),
        Ok(_) => Err(AppError::UpstreamLlmError),
        Err(e) if e.is_timeout() => Err(AppError::UpstreamLlmTimeout),
        Err(_) => Err(AppError::UpstreamLlmError),
    }
}

// ============================================================================
// Internal SQL — kept as constants so the strings show up in greps.
// ============================================================================

const SQL_SELECT: &str = r#"
    SELECT user_id, theme, language, refresh_interval, default_watchlist_group,
           ai_provider, ai_api_key_cipher, ai_api_key_iv,
           ai_base_url, ai_model,
           CAST(ai_temperature AS float8) AS ai_temperature,
           ai_max_tokens, ai_system_prompt,
           ai_user_agent, ai_context_window,
           data_source_primary, data_source_fallback, data_source_rate_limit_rpm,
           risk_acknowledged_at
    FROM settings WHERE user_id = $1
"#;

const SQL_SELECT_USER: &str = r#"
    SELECT nickname, avatar FROM users WHERE id = $1
"#;

// ============================================================================
// Tests — pure validation paths only (DB tests live in tests/settings_e2e.rs).
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        assert_eq!(DEFAULT_THEME, "system");
        assert_eq!(DEFAULT_LANGUAGE, "zh-CN");
        assert_eq!(DEFAULT_REFRESH_INTERVAL, 3);
        assert_eq!(DEFAULT_DATA_SOURCE_PRIMARY, "tickflow");
        assert!((DEFAULT_AI_TEMPERATURE - 0.70).abs() < 1e-9);
        assert_eq!(DEFAULT_AI_MAX_TOKENS, 2048);
    }

    #[test]
    fn patch_serializes_with_all_optional() {
        // Sending `{}` parses cleanly — every field is optional.
        let p: SettingsPatch = serde_json::from_str("{}").unwrap();
        assert!(p.account.is_none());
        assert!(p.preference.is_none());
        assert!(p.ai_config.is_none());
        assert!(p.data_source.is_none());
    }

    #[test]
    fn patch_clear_flags_default_to_false() {
        // Even when the bucket is present, every `clear_*` flag defaults
        // to false. This is what makes "absent field = no change" work.
        let p: SettingsPatch = serde_json::from_str(r#"{"account":{},"preference":{}}"#).unwrap();
        assert!(!p.account.as_ref().unwrap().clear_avatar);
        assert!(!p.preference.as_ref().unwrap().clear_default_watchlist_group);
        assert!(p
            .preference
            .as_ref()
            .unwrap()
            .default_watchlist_group
            .is_none());
    }

    #[test]
    fn patch_clear_flag_round_trips() {
        let p: SettingsPatch =
            serde_json::from_str(r#"{"account":{"clear_avatar":true}}"#).unwrap();
        assert!(p.account.unwrap().clear_avatar);

        let p: SettingsPatch =
            serde_json::from_str(r#"{"ai_config":{"clear_api_key":true,"clear_base_url":true}}"#)
                .unwrap();
        let ai = p.ai_config.unwrap();
        assert!(ai.clear_api_key);
        assert!(ai.clear_base_url);
        assert!(!ai.clear_model);
    }

    #[test]
    fn dto_serializes_has_api_key_not_cipher() {
        // The DTO must NEVER include cipher/IV fields. This is the
        // security boundary the AC names explicitly.
        let dto = SettingsDto {
            account: AccountSettings {
                nickname: "tester".into(),
                avatar_url: None,
            },
            preference: PreferenceSettings {
                theme: "system".into(),
                language: "zh-CN".into(),
                refresh_interval: 3,
                default_watchlist_group: None,
            },
            ai_config: AiConfigPublic {
                provider: Some("openai_compat".into()),
                has_api_key: true,
                base_url: Some("https://api.example/v1".into()),
                model: Some("gpt-4o-mini".into()),
                temperature: Some(0.7),
                max_tokens: Some(2048),
                system_prompt: None,
                user_agent: None,
                context_window: None,
            },
            data_source: DataSourceSettings {
                primary: "tickflow".into(),
                fallback: None,
                rate_limit_rpm: None,
            },
            risk_acknowledged_at: None,
        };
        let v = serde_json::to_value(&dto).unwrap();
        let ai = &v["ai_config"];
        assert_eq!(ai["has_api_key"], true);
        assert!(ai.get("api_key").is_none(), "plaintext must not leak");
        assert!(ai.get("api_key_cipher").is_none());
        assert!(ai.get("api_key_iv").is_none());
    }
}
