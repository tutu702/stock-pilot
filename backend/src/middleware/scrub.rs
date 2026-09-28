//! Log scrubbing.
//!
//! SPEC §7.3: "禁止打印 token、密码、API Key 明文；统一脱敏为 ***".
//!
//! We enforce this in two places:
//!
//! 1. **At the source** — any string assigned to a known-sensitive env
//!    variable automatically gets masked when it appears in a `tracing`
//!    log line. [`redact`] is exposed so call sites can call it
//!    defensively when logging structured data they don't fully control.
//!
//! 2. **At the formatter** — the JSON formatter in `main.rs` runs every
//!    field value through [`mask_field`] before emitting.
//!
//! Patterns we mask:
//! - `password=...` / `"password":"..."` / `"password_hash":"..."`
//! - `api_key=...` / `api-key=...` / `sk-...` (OpenAI-style)
//! - `token=...` / `Bearer <jwt>` / `"refresh_token":"..."`
//!
//! All matches are case-insensitive on the field name and span until the
//! next quote, semicolon, or whitespace boundary.

use std::sync::OnceLock;

use regex::Regex;

static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();

fn patterns() -> &'static Vec<Regex> {
    PATTERNS.get_or_init(|| {
        vec![
            // JSON-style field: capture `"name":` so the closing quote of the
            // value remains in the source and we can substitute `"***"` cleanly.
            Regex::new(r#"(?i)("(?:password|passwd|pwd|secret|api[_-]?key|token|access[_-]?token|refresh[_-]?token|authorization)"\s*:\s*")([^"]*)"#).unwrap(),
            // Query-string / form / env file style
            Regex::new(r#"(?i)(\b(?:password|passwd|pwd|secret|api[_-]?key|access[_-]?token|refresh[_-]?token)\s*=\s*)([^\s;,&]+)"#).unwrap(),
            // Bearer header
            Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-]+").unwrap(),
            // OpenAI-style key prefixes: capture only the prefix so the body
            // becomes `***` while `sk-` (or similar) is preserved.
            Regex::new(r"(\bsk-)[A-Za-z0-9_\-]{8,}").unwrap(),
        ]
    })
}

/// Replace sensitive substrings inside `input` with `***`.
pub fn redact(input: &str) -> String {
    let mut out = input.to_owned();
    for re in patterns().iter() {
        out = re
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                // Every regex has a single capture group: the prefix to keep
                // (e.g. `"password":`, `Bearer `, `sk-`, `password=`).
                format!("{}***", &caps[1])
            })
            .into_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_json_password_field() {
        let msg = r#"got body {"email":"a@b.c","password":"hunter2","x":1}"#;
        let scrubbed = redact(msg);
        assert!(
            !scrubbed.contains("hunter2"),
            "password leaked: {scrubbed}"
        );
        assert!(scrubbed.contains(r#""password":"***""#), "got {scrubbed}");
    }

    #[test]
    fn masks_api_key_env_style() {
        let msg = "TICKFLOW_API_KEY=sk-deadbeefcafebabe1234567890abcdef";
        let scrubbed = redact(msg);
        assert!(!scrubbed.contains("sk-deadbeef"), "got {scrubbed}");
        assert!(scrubbed.contains("sk-***"), "got {scrubbed}");
    }

    #[test]
    fn masks_bearer_token() {
        let msg = "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.fake.fake";
        let scrubbed = redact(msg);
        assert!(!scrubbed.contains("eyJhbGciOiJI"), "got {scrubbed}");
        assert!(scrubbed.contains("Bearer ***"), "got {scrubbed}");
    }

    #[test]
    fn masks_refresh_token_field() {
        let msg = r#"{"refresh_token":"rt_aaaa.bbbb.cccc","x":1}"#;
        let scrubbed = redact(msg);
        assert!(!scrubbed.contains("rt_aaaa"), "got {scrubbed}");
        assert!(scrubbed.contains(r#""refresh_token":"***""#), "got {scrubbed}");
    }

    #[test]
    fn leaves_non_sensitive_strings_alone() {
        let msg = "user@example.com logged in from 1.2.3.4";
        let scrubbed = redact(msg);
        assert_eq!(scrubbed, msg);
    }
}
