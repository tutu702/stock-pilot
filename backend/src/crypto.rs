//! AES-256-GCM encryption for sensitive per-user secrets (Issue #5: AI API keys).
//!
//! Per SPEC §7.3 + tech-design §8.2: API keys are encrypted at rest with a
//! random 12-byte nonce per encryption. The master key is loaded from
//! `AppConfig::encryption_key_hex` (32-byte hex / 64 chars) and is the
//! ONLY thing protecting the ciphertext. Operators MUST rotate the env
//! var and re-encrypt in place if the master is ever disclosed.
//!
//! Storage layout in the `settings` table:
//!   - `ai_api_key_cipher` bytea — ciphertext + 16-byte GCM tag
//!   - `ai_api_key_iv`     bytea — 12-byte nonce
//!
//! Plaintext is never logged. Functions take plaintext as `&str` and return
//! `Result<Vec<u8>, AppError>`; callers handle persistence.

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key};

use crate::error::AppError;

/// Standard 96-bit (12-byte) nonce length for AES-256-GCM.
pub const NONCE_LEN: usize = 12;

/// Encrypt `plaintext` under `master_key`. A fresh random nonce is generated
/// for every call so the same plaintext under the same key produces distinct
/// ciphertexts (IND-CPA under nonce uniqueness).
///
/// `master_key` must be exactly 32 bytes (the env-derived hex is decoded
/// before this point). Returns `(ciphertext_with_tag, nonce)`.
pub fn encrypt(
    master_key: &[u8; 32],
    plaintext: &[u8],
) -> Result<(Vec<u8>, [u8; NONCE_LEN]), AppError> {
    use rand::RngCore;
    let mut nonce = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce);

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(master_key));
    let ct = cipher
        .encrypt(
            GenericArray::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: b"",
            },
        )
        .map_err(|e| AppError::Internal(format!("aes-gcm encrypt: {e}")))?;
    Ok((ct, nonce))
}

/// Decrypt `ciphertext_with_tag` under `master_key` + `nonce`. The tag is
/// the last 16 bytes of `ciphertext_with_tag` (GCM appends it).
pub fn decrypt(
    master_key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    ciphertext_with_tag: &[u8],
) -> Result<Vec<u8>, AppError> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(master_key));
    cipher
        .decrypt(
            GenericArray::from_slice(nonce),
            Payload {
                msg: ciphertext_with_tag,
                aad: b"",
            },
        )
        .map_err(|e| AppError::Internal(format!("aes-gcm decrypt: {e}")))
}

/// Decode the 64-char hex master key from `AppConfig::encryption_key_hex`
/// into 32 raw bytes. Returns `Internal` on any length mismatch — config
/// validation already rejects malformed hex, so a failure here means the
/// caller's hex string slipped past that check.
pub fn decode_master_key(hex_str: &str) -> Result<[u8; 32], AppError> {
    let bytes =
        hex::decode(hex_str).map_err(|e| AppError::Internal(format!("encryption key hex: {e}")))?;
    if bytes.len() != 32 {
        return Err(AppError::Internal(format!(
            "encryption key length: expected 32, got {}",
            bytes.len()
        )));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic test key — never used in production.
    fn test_key() -> [u8; 32] {
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = i as u8;
        }
        k
    }

    #[test]
    fn round_trip_recovers_plaintext() {
        let key = test_key();
        let plaintext = b"sk-openai-test-1234567890";

        let (ct, nonce) = encrypt(&key, plaintext).expect("encrypt");
        assert_eq!(nonce.len(), NONCE_LEN);
        // GCM appends a 16-byte tag → ciphertext length = plaintext + 16.
        assert_eq!(ct.len(), plaintext.len() + 16);

        let pt = decrypt(&key, &nonce, &ct).expect("decrypt");
        assert_eq!(pt, plaintext);
    }

    #[test]
    fn distinct_nonces_produce_distinct_ciphertexts() {
        let key = test_key();
        let plaintext = b"identical-input";

        let (ct1, n1) = encrypt(&key, plaintext).unwrap();
        let (ct2, n2) = encrypt(&key, plaintext).unwrap();
        assert_ne!(n1, n2, "nonce must differ between calls");
        assert_ne!(ct1, ct2, "ciphertext must differ when nonce differs");
    }

    #[test]
    fn decrypt_rejects_tampered_ciphertext() {
        let key = test_key();
        let (mut ct, nonce) = encrypt(&key, b"secret").unwrap();
        // Flip a bit in the ciphertext body. AES-GCM auth tag should reject.
        ct[0] ^= 0x01;
        assert!(decrypt(&key, &nonce, &ct).is_err());
    }

    #[test]
    fn decode_master_key_accepts_64_hex_chars() {
        let hex = "0".repeat(64);
        let k = decode_master_key(&hex).unwrap();
        assert_eq!(k, [0u8; 32]);
    }

    #[test]
    fn decode_master_key_rejects_short_input() {
        assert!(decode_master_key("abcd").is_err());
    }
}
