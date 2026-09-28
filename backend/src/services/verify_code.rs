//! Email verification codes.
//!
//! `POST /auth/verify-code {email, purpose}` mints a 6-digit code, stores it
//! in Redis with a 300s TTL, optionally echoes it via the dev logger, and
//! rate-limits per-email/per-day. `POST /auth/register` and
//! `POST /auth/forgot-password` consume the code via [`consume`].
//!
//! Storage layout:
//! - `email_code:{email}:{purpose}`        → code, TTL 300s
//! - `email_code_rate:{email}:min`         → flag, TTL 60s (≤1/min/email)
//! - `email_code_rate:{email}:day`         → counter, TTL 86400s (≤10/day/email)
//!
//! Acceptance (Issue #4 AC):
//!  - TTL = 5 min → `auth.code_expired` after expiry
//!  - wrong code  → `auth.code_mismatch`
//!  - rate-limit  → `RateLimitExceeded` (HTTP 429)
//!  - purpose-specific guards: `auth.email_registered` / `auth.email_not_registered`
//!  - dev logger gated by env `LOG_DEV_VERIFICATION_CODES=true`

use std::time::Duration;

use rand::Rng;
use redis::AsyncCommands;

use crate::error::AppError;
use crate::state::AppState;

pub const CODE_TTL: Duration = Duration::from_secs(300);
pub const RATE_LIMIT_MIN: Duration = Duration::from_secs(60);
pub const RATE_LIMIT_DAY: Duration = Duration::from_secs(86_400);
pub const DAILY_CAP: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Register,
    Reset,
}

impl Purpose {
    fn as_str(&self) -> &'static str {
        match self {
            Purpose::Register => "register",
            Purpose::Reset => "reset",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "register" => Some(Purpose::Register),
            "reset" => Some(Purpose::Reset),
            _ => None,
        }
    }
}

/// Mints + stores a fresh code. Returns the TTL so the client can show a
/// countdown. Validation of (purpose × email_exists) happens BEFORE this
/// call (see routes::auth).
pub async fn issue(
    state: &AppState,
    email: &str,
    purpose: Purpose,
) -> Result<u64, AppError> {
    let email = email.trim().to_lowercase();

    // Rate-limit guards
    enforce_per_minute(state, &email).await?;
    enforce_per_day(state, &email).await?;

    // Generate a 6-digit code
    let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));

    // Store
    if let Some(redis) = state.redis.as_ref() {
        let mut conn = redis.clone();
        let key = format!("email_code:{}:{}", email, purpose.as_str());
        let _: redis::RedisResult<()> = conn
            .set_ex(&key, &code, CODE_TTL.as_secs())
            .await;
    } else {
        // Fail-open is wrong here — the entire register/reset flow hinges
        // on the code being consumable later. Surface a 503 so the client
        // knows the request didn't actually persist. (In production we
        // refuse to start without Redis, see state.rs.)
        return Err(AppError::Internal(
            "verification code store unavailable".into(),
        ));
    }

    // Single gated dev log — never log in production.
    if std::env::var("LOG_DEV_VERIFICATION_CODES").as_deref() == Ok("true") {
        tracing::info!(
            target: "stock_pilot.dev_verify",
            email = email,
            purpose = purpose.as_str(),
            code = code,
            expires_in = CODE_TTL.as_secs(),
            "verification code issued (DEV only)"
        );
    } else {
        tracing::info!(
            email = email,
            purpose = purpose.as_str(),
            expires_in = CODE_TTL.as_secs(),
            "verification code issued"
        );
    }

    Ok(CODE_TTL.as_secs())
}

/// Consume a code. Returns `Ok(())` iff the code matches and hasn't expired.
/// On any mismatch the stored code is left untouched (so a user can retry
/// before TTL). On success it is deleted so it cannot be reused.
pub async fn consume(
    state: &AppState,
    email: &str,
    code: &str,
    purpose: Purpose,
) -> Result<(), AppError> {
    let email = email.trim().to_lowercase();

    let Some(redis) = state.redis.as_ref() else {
        return Err(AppError::Internal(
            "verification code store unavailable".into(),
        ));
    };
    let mut conn = redis.clone();
    let key = format!("email_code:{}:{}", email, purpose.as_str());

    let stored: Option<String> = conn.get(&key).await.map_err(|e| {
        AppError::Internal(format!("redis get: {e}"))
    })?;

    match stored {
        None => Err(AppError::AuthCodeExpired),
        Some(s) if s != code => Err(AppError::AuthCodeMismatch),
        Some(_) => {
            // Single-use: delete so it can't be replayed.
            let _: redis::RedisResult<()> = conn.del(&key).await;
            Ok(())
        }
    }
}

// --- purpose-specific email-exists guards ------------------------------------

/// Reject `purpose=register` if the email is already taken (409).
pub async fn check_email_unregistered(state: &AppState, email: &str) -> Result<(), AppError> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE email = $1 LIMIT 1")
            .bind(email.trim().to_ascii_lowercase())
            .fetch_optional(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("db: {e}")))?;
    if row.is_some() {
        Err(AppError::AuthEmailRegistered)
    } else {
        Ok(())
    }
}

/// Reject `purpose=reset` if the email does not exist (400 `auth.email_not_registered`).
pub async fn check_email_registered(state: &AppState, email: &str) -> Result<(), AppError> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE email = $1 LIMIT 1")
            .bind(email.trim().to_ascii_lowercase())
            .fetch_optional(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("db: {e}")))?;
    if row.is_none() {
        Err(AppError::AuthEmailNotRegistered)
    } else {
        Ok(())
    }
}

// --- rate-limit helpers ------------------------------------------------------

async fn enforce_per_minute(state: &AppState, email: &str) -> Result<(), AppError> {
    let Some(redis) = state.redis.as_ref() else { return Ok(()) };
    let mut conn = redis.clone();
    let key = format!("email_code_rate:{email}:min");
    let prior: redis::RedisResult<Option<String>> = conn.get(&key).await;
    if matches!(prior, Ok(Some(_))) {
        // Bump the per-day counter even on a rejected send so 11 attempts
        // cap the daily limit, not just the successful ones.
        bump_day(state, email).await;
        return Err(AppError::RateLimitExceeded);
    }
    let _: redis::RedisResult<()> = conn
        .set_ex(&key, "1", RATE_LIMIT_MIN.as_secs())
        .await;
    Ok(())
}

async fn enforce_per_day(state: &AppState, email: &str) -> Result<(), AppError> {
    let Some(redis) = state.redis.as_ref() else {
        return Ok(());
    };
    let mut conn = redis.clone();
    let key = format!("email_code_rate:{email}:day");

    let count: i64 = match conn.incr(&key, 1i64).await {
        Ok(n) => n,
        Err(_) => return Ok(()), // fail-open on Redis blips
    };
    if count == 1 {
        let _: redis::RedisResult<()> = conn.expire(&key, RATE_LIMIT_DAY.as_secs() as i64).await;
    }
    if count > DAILY_CAP {
        return Err(AppError::RateLimitExceeded);
    }
    Ok(())
}

async fn bump_day(state: &AppState, email: &str) {
    let Some(redis) = state.redis.as_ref() else { return };
    let mut conn = redis.clone();
    let key = format!("email_code_rate:{email}:day");
    let _: redis::RedisResult<i64> = conn.incr(&key, 1i64).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purpose_round_trip() {
        assert_eq!(Purpose::parse("register"), Some(Purpose::Register));
        assert_eq!(Purpose::parse("reset"), Some(Purpose::Reset));
        assert_eq!(Purpose::parse("nope"), None);
        assert_eq!(Purpose::Register.as_str(), "register");
    }

    #[allow(dead_code)]
    fn _other_unused(_x: &str) {}

    #[test]
    fn generated_code_is_six_digits() {
        let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn constants_match_spec() {
        assert_eq!(CODE_TTL, Duration::from_secs(300));          // 5 min
        assert_eq!(RATE_LIMIT_MIN, Duration::from_secs(60));     // 1/min
        assert_eq!(DAILY_CAP, 10);                                // 10/day
    }
}
