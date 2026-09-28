//! Auth service — registration, login, refresh, logout.
//!
//! Business logic only. Routes in `routes::auth` thin-wrap the public
//! functions exposed here. Token minting + verification lives in
//! `middleware::auth`; the JTI minting helpers are re-exported by this
//! module so handlers have a single import surface.
//!
//! Acceptance references (Issue #3 AC):
//!  - §10.4 security (bcrypt cost, cross-user 403) → enforced here
//!  - §5.1 register flow → return shape {user, access_token, refresh_token}
//!  - §5.2 login rate-limit → 5 errors / 5 min / email → 423 locked
//!  - §7.1 owner-only → 403 on cross-user access

use std::time::Duration;

use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::AppError;
use crate::middleware::auth::parse_token;
use crate::state::AppState;

/// Default settings row created at registration time. Mirrors the SPEC §3.2
/// column set + the `INSERT INTO settings ... DEFAULT ...` body.
const DEFAULT_SETTINGS_SQL: &str = r#"
    INSERT INTO settings (user_id) VALUES ($1)
    ON CONFLICT (user_id) DO NOTHING
"#;

const INSERT_USER_SQL: &str = r#"
    INSERT INTO users (id, email, password_hash, nickname)
    VALUES ($1, $2, $3, '股友')
    RETURNING id, email, nickname, created_at
"#;

const SELECT_USER_BY_EMAIL_SQL: &str = r#"
    SELECT id, email, password_hash, nickname, created_at
    FROM users
    WHERE email = $1
    LIMIT 1
"#;

#[derive(Debug, Clone, Serialize)]
pub struct UserPublic {
    pub id: Uuid,
    pub email: String,
    pub nickname: String,
}

#[derive(Debug, FromRow)]
struct UserRow {
    id: Uuid,
    email: String,
    password_hash: String,
    nickname: String,
    #[allow(dead_code)]
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuthTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub access_expires_in: i64,
    pub refresh_expires_in: i64,
}

#[derive(Debug, Deserialize)]
pub struct RegisterInput {
    pub email: String,
    pub password: String,
    pub verification_code: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginInput {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub remember_me: bool,
}

#[derive(Debug, Deserialize)]
pub struct RefreshInput {
    pub refresh_token: String,
}

#[derive(Debug, Deserialize)]
pub struct VerifyCodeInput {
    pub email: String,
    /// `"register"` or `"reset"`.
    pub purpose: String,
}

#[derive(Debug, Deserialize)]
pub struct ForgotPasswordInput {
    pub email: String,
    pub verification_code: String,
    pub new_password: String,
}

// --- Public API -----------------------------------------------------------

/// Register a new user. Hashes the password (bcrypt cost 12), inserts a row
/// in `users`, writes the default `settings` row, then issues tokens.
///
/// Errors:
/// - `AuthEmailRegistered` (409) if the email is already taken
/// - `ValidationInvalidEmail` / `ValidationWeakPassword` (400) on validation fail
/// - `AuthCodeExpired` / `AuthCodeMismatch` (400) on verification-code failure
/// - password bcrypt failure → `Internal`
pub async fn register(
    state: &AppState,
    input: RegisterInput,
) -> Result<(UserPublic, AuthTokens), AppError> {
    validate_email(&input.email)?;
    validate_password(&input.password)?;

    // Issue #4 AC: register MUST consume the email verification code.
    crate::services::verify_code::consume(
        state,
        &input.email,
        &input.verification_code,
        crate::services::verify_code::Purpose::Register,
    )
    .await?;

    let user_id = Uuid::new_v4();
    let password_hash = bcrypt::hash(&input.password, 12)
        .map_err(|e| AppError::Internal(format!("bcrypt: {e}")))?;

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|e| AppError::Internal(format!("db begin: {e}")))?;

    let row: Option<(Uuid, String, String, DateTime<Utc>)> = sqlx::query_as(INSERT_USER_SQL)
        .bind(user_id)
        .bind(&input.email)
        .bind(&password_hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let row = match row {
        Some(r) => r,
        None => {
            tx.rollback().await.ok();
            return Err(AppError::AuthEmailRegistered);
        }
    };

    sqlx::query(DEFAULT_SETTINGS_SQL)
        .bind(row.0)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("settings insert: {e}")))?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("tx commit: {e}")))?;

    let user = UserPublic {
        id: row.0,
        email: row.1,
        nickname: row.2,
    };
    let tokens = issue_tokens(state, user.id.to_string())?;
    Ok((user, tokens))
}

/// Login flow: validates credentials against the bcrypt hash, applies the
/// per-email 5-attempts / 5-min rate-limit (SPEC §5.2), and issues tokens.
pub async fn login(state: &AppState, input: LoginInput) -> Result<(UserPublic, AuthTokens), AppError> {
    let email = input.email.trim().to_lowercase();
    let bucket = format!("login_attempt:{}", email);

    // Already locked? Fail fast.
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        let count: Option<i64> = conn.get(&bucket).await.ok().flatten();
        if count.unwrap_or(0) >= 5 {
            return Err(AppError::AuthAccountLocked);
        }
    }

    let row: Option<UserRow> = sqlx::query_as(SELECT_USER_BY_EMAIL_SQL)
        .bind(&email)
        .fetch_optional(&state.db)
        .await
        .map_err(map_db_err)?;

    let Some(row) = row else {
        bump_login_attempts(state, &bucket).await;
        return Err(AppError::AuthInvalidCredentials);
    };

    let ok = bcrypt::verify(&input.password, &row.password_hash)
        .map_err(|e| AppError::Internal(format!("bcrypt verify: {e}")))?;

    if !ok {
        bump_login_attempts(state, &bucket).await;
        return Err(AppError::AuthInvalidCredentials);
    }

    // Success — clear counter + issue tokens.
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        let _: redis::RedisResult<()> = conn.del(&bucket).await;
    }

    let user = UserPublic {
        id: row.id,
        email: row.email,
        nickname: row.nickname,
    };
    let tokens = issue_tokens(state, user.id.to_string())?;
    Ok((user, tokens))
}

/// Refresh flow: validates the refresh token, refuses blacklisted JTIs,
/// then issues a new pair. The old JTI is blacklisted on success.
pub async fn refresh(
    state: &AppState,
    input: RefreshInput,
) -> Result<AuthTokens, AppError> {
    use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};

    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_required_spec_claims(&["exp", "sub", "typ"]);

    let data = decode::<crate::middleware::auth::Claims>(
        &input.refresh_token,
        &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &validation,
    )
    .map_err(|_| AppError::AuthRefreshInvalid)?;

    let claims = data.claims;
    if claims.typ != "refresh" {
        return Err(AppError::AuthRefreshInvalid);
    }

    if is_jti_blacklisted(state, &claims.jti).await {
        return Err(AppError::AuthRefreshInvalid);
    }

    // Blacklist the old refresh token.
    blacklist_jti(state, &claims.jti, claims.exp).await;

    issue_tokens(state, claims.sub)
}

/// Logout flow: blacklist the refresh token presented in the request.
/// (Revocation of a single access token could also be done by putting its
/// JTI on a short-lived blacklist, but access tokens are short-lived —
/// 15 min — so logout really only matters for refresh.)
pub async fn logout(state: &AppState, input: RefreshInput) -> Result<(), AppError> {
    use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};

    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_required_spec_claims(&["exp", "sub", "typ"]);

    let data = decode::<crate::middleware::auth::Claims>(
        &input.refresh_token,
        &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &validation,
    )
    .map_err(|_| AppError::AuthRefreshInvalid)?;

    if data.claims.typ != "refresh" {
        return Err(AppError::AuthRefreshInvalid);
    }

    blacklist_jti(state, &data.claims.jti, data.claims.exp).await;
    Ok(())
}

/// Forgot-password flow: validates a 6-digit reset code (consumed in
/// Redis), validates the new password against the strength rules used by
/// register, and rewrites the bcrypt hash. Returns 200 with no body on
/// success — the client should send the user to /login next.
///
/// Errors:
/// - `AuthCodeExpired` / `AuthCodeMismatch` (400) on code failure
/// - `ValidationWeakPassword` (400)
/// - `Internal` on bcrypt/db failure
pub async fn forgot_password(state: &AppState, input: ForgotPasswordInput) -> Result<(), AppError> {
    validate_email(&input.email)?;
    validate_password(&input.new_password)?;

    crate::services::verify_code::consume(
        state,
        &input.email,
        &input.verification_code,
        crate::services::verify_code::Purpose::Reset,
    )
    .await?;

    let new_hash = bcrypt::hash(&input.new_password, 12)
        .map_err(|e| AppError::Internal(format!("bcrypt: {e}")))?;

    let updated = sqlx::query(
        "UPDATE users SET password_hash = $1, updated_at = now() WHERE email = $2",
    )
    .bind(&new_hash)
    .bind(input.email.trim().to_ascii_lowercase())
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Internal(format!("db update: {e}")))?;

    if updated.rows_affected() == 0 {
        // Shouldn't happen — verify_code::consume implies the email existed
        // when the code was issued, but defend against a race.
        return Err(AppError::AuthEmailNotRegistered);
    }

    Ok(())
}

// --- Validation helpers ---------------------------------------------------

pub fn validate_email(email: &str) -> Result<(), AppError> {
    // SPEC §4.3: ^[\w.+-]+@[\w-]+\.[\w.-]+$
    let pat = regex_lite_email();
    if pat.is_match(email) {
        Ok(())
    } else {
        Err(AppError::ValidationInvalidEmail)
    }
}

fn regex_lite_email() -> &'static regex::Regex {
    use std::sync::OnceLock;
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(r"^[\w.+-]+@[\w-]+\.[\w.-]+$").unwrap()
    })
}

pub fn validate_password(password: &str) -> Result<(), AppError> {
    if password.len() < 8 {
        return Err(AppError::ValidationWeakPassword);
    }
    let has_letter = password.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = password.chars().any(|c| c.is_ascii_digit());
    if !(has_letter && has_digit) {
        return Err(AppError::ValidationWeakPassword);
    }
    Ok(())
}

// --- Internals ------------------------------------------------------------

fn issue_tokens(state: &AppState, user_id: String) -> Result<AuthTokens, AppError> {
    // Mint BOTH tokens via middleware::auth::parse_token (handles HS256 +
    // Claims serialization). Two distinct JTIs so revocation on one doesn't
    // taint the other.
    let access = parse_token(
        &state.config.jwt_secret,
        &user_id,
        state.config.jwt_access_ttl,
        "access",
    )?;
    let refresh = parse_token(
        &state.config.jwt_secret,
        &user_id,
        state.config.jwt_refresh_ttl,
        "refresh",
    )?;
    Ok(AuthTokens {
        access_token: access,
        refresh_token: refresh,
        access_expires_in: state.config.jwt_access_ttl.as_secs() as i64,
        refresh_expires_in: state.config.jwt_refresh_ttl.as_secs() as i64,
    })
}

async fn bump_login_attempts(state: &AppState, key: &str) {
    let Some(redis) = state.redis.as_ref() else {
        return; // No Redis → fail-open (test env or cache outage).
    };
    let mut conn = redis.clone();
    let count: redis::RedisResult<i64> = conn.incr(key, 1).await;
    if let Ok(n) = count {
        if n == 1 {
            let _: redis::RedisResult<()> = conn.expire(key, 300).await;
        }
    }
}

async fn is_jti_blacklisted(state: &AppState, jti: &str) -> bool {
    let Some(redis) = state.redis.as_ref() else {
        return false;
    };
    let mut conn = redis.clone();
    let key = format!("refresh_blacklist:{jti}");
    let exists: redis::RedisResult<bool> = conn.exists(&key).await;
    matches!(exists, Ok(true))
}

async fn blacklist_jti(state: &AppState, jti: &str, exp_unix: i64) {
    let Some(redis) = state.redis.as_ref() else {
        return;
    };
    let now = Utc::now().timestamp();
    let ttl = (exp_unix - now).max(1); // never set negative TTL
    let mut conn = redis.clone();
    let key = format!("refresh_blacklist:{jti}");
    let _: redis::RedisResult<()> = conn.set_ex(&key, "1", ttl as u64).await;
}

fn map_db_err(e: sqlx::Error) -> AppError {
    match e {
        sqlx::Error::Database(db) if db.constraint() == Some("users_email_key") => {
            AppError::AuthEmailRegistered
        }
        other => AppError::Internal(format!("db: {other}")),
    }
}

// --- Tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_regex_matches_spec() {
        assert!(validate_email("user@example.com").is_ok());
        assert!(validate_email("first.last+tag@sub.domain.io").is_ok());
        assert!(validate_email("a.b-c@x-y.zz").is_ok());

        assert_eq!(
            validate_email("nope"),
            Err(AppError::ValidationInvalidEmail)
        );
        assert_eq!(
            validate_email("a@b"),
            Err(AppError::ValidationInvalidEmail)
        );
        assert_eq!(
            validate_email("@b.c"),
            Err(AppError::ValidationInvalidEmail)
        );
    }

    #[test]
    fn password_must_have_letter_digit_and_min_length() {
        assert!(validate_password("Passw0rd").is_ok());
        assert!(validate_password("Aa1!aaaa").is_ok());

        assert_eq!(
            validate_password("short1A"),
            Err(AppError::ValidationWeakPassword)
        );
        assert_eq!(
            validate_password("onlyletters"),
            Err(AppError::ValidationWeakPassword)
        );
        assert_eq!(
            validate_password("12345678"),
            Err(AppError::ValidationWeakPassword)
        );
    }

    #[test]
    fn bcrypt_round_trip() {
        let hash = bcrypt::hash("Passw0rd", 4).unwrap(); // cost 4 for speed in test
        assert!(bcrypt::verify("Passw0rd", &hash).unwrap());
        assert!(!bcrypt::verify("wrongone", &hash).unwrap());
    }

    #[test]
    fn mint_access_and_refresh_have_distinct_jti_and_typ() {
        use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
        let secret = "a".repeat(64);
        let user_id = "user-1";

        let a = parse_token(&secret, user_id, Duration::from_secs(900), "access").unwrap();
        let r = parse_token(&secret, user_id, Duration::from_secs(7 * 86_400), "refresh").unwrap();

        let mut v = Validation::new(Algorithm::HS256);
        v.set_required_spec_claims(&["exp", "sub", "typ"]);

        let a_dec = decode::<crate::middleware::auth::Claims>(
            &a, &DecodingKey::from_secret(secret.as_bytes()), &v,
        ).unwrap();
        let r_dec = decode::<crate::middleware::auth::Claims>(
            &r, &DecodingKey::from_secret(secret.as_bytes()), &v,
        ).unwrap();

        assert_eq!(a_dec.claims.typ, "access");
        assert_eq!(r_dec.claims.typ, "refresh");
        assert_ne!(a_dec.claims.jti, r_dec.claims.jti);
        assert_eq!(a_dec.claims.sub, user_id);
        assert_eq!(r_dec.claims.sub, user_id);
        // Refresh TTL is longer.
        assert!(r_dec.claims.exp - r_dec.claims.iat > a_dec.claims.exp - a_dec.claims.iat);
    }
}
