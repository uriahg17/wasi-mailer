//! Authenticated encryption for application-managed string secrets.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use sha2::{Digest, Sha256};
use std::sync::Once;
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::error::{ForgeError, Result};

// Keep the old project name in this derivation so existing encrypted demo data remains decryptable.
const DEVELOPMENT_SECRET: &str = "mail-gol-development-secret-change-before-deployment";
static DEVELOPMENT_KEY_WARNING: Once = Once::new();

/// Returns whether this secret selects the fixed development encryption key.
#[must_use]
pub fn is_default_secret(secret: Option<&str>) -> bool {
    secret.is_none_or(|value| value.trim().is_empty() || value == DEVELOPMENT_SECRET)
}

/// Derives a 256-bit encryption key from the configured application secret.
pub fn key_from_secret(secret: Option<&str>) -> [u8; 32] {
    let Some(secret) = secret.filter(|value| !value.is_empty()) else {
        DEVELOPMENT_KEY_WARNING.call_once(|| {
            tracing::warn!("WASI_MAILER_APP_SECRET is unset; using a fixed development key");
        });
        return Sha256::digest(DEVELOPMENT_SECRET.as_bytes()).into();
    };
    Sha256::digest(secret.as_bytes()).into()
}

/// Encrypts a UTF-8 string using AES-256-GCM.
pub fn encrypt(key: &[u8; 32], plaintext: &str) -> Result<String> {
    let token = generate_opaque_token("nonce")?;
    let nonce_bytes = hex::decode(&token[6..30])
        .map_err(|error| ForgeError::Internal(format!("nonce decoding failed: {error}")))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| ForgeError::Internal("invalid AES-256-GCM key".to_owned()))?;
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|_| ForgeError::Internal("secret encryption failed".to_owned()))?;
    Ok(format!(
        "v1:{}:{}",
        STANDARD_NO_PAD.encode(nonce_bytes),
        STANDARD_NO_PAD.encode(ciphertext)
    ))
}

/// Authenticates and decrypts a string in the versioned secret-box format.
pub fn decrypt(key: &[u8; 32], value: &str) -> Result<String> {
    let mut parts = value.split(':');
    let (Some("v1"), Some(encoded_nonce), Some(encoded_ciphertext), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ForgeError::BadRequest(
            "unsupported encrypted secret format".to_owned(),
        ));
    };
    let nonce_bytes = STANDARD_NO_PAD
        .decode(encoded_nonce)
        .map_err(|_| ForgeError::BadRequest("invalid encrypted secret nonce".to_owned()))?;
    if nonce_bytes.len() != 12 {
        return Err(ForgeError::BadRequest(
            "invalid encrypted secret nonce length".to_owned(),
        ));
    }
    let ciphertext = STANDARD_NO_PAD
        .decode(encoded_ciphertext)
        .map_err(|_| ForgeError::BadRequest("invalid encrypted secret ciphertext".to_owned()))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| ForgeError::Internal("invalid AES-256-GCM key".to_owned()))?;
    let plaintext = cipher
        .decrypt(nonce, ciphertext.as_ref())
        .map_err(|_| ForgeError::BadRequest("encrypted secret authentication failed".to_owned()))?;
    String::from_utf8(plaintext)
        .map_err(|_| ForgeError::BadRequest("encrypted secret is not UTF-8".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{DEVELOPMENT_SECRET, decrypt, encrypt, is_default_secret};

    #[test]
    fn development_secret_is_flagged_as_default() {
        assert!(is_default_secret(None));
        assert!(is_default_secret(Some("  ")));
        assert!(is_default_secret(Some(DEVELOPMENT_SECRET)));
        assert!(!is_default_secret(Some("a-private-application-secret")));
    }

    #[test]
    fn secret_box_round_trips() {
        let key = [7_u8; 32];
        let encrypted = encrypt(&key, "provider-secret").unwrap_or_default();
        assert_eq!(
            decrypt(&key, &encrypted).ok().as_deref(),
            Some("provider-secret")
        );
    }

    #[test]
    fn secret_box_rejects_tampering() {
        let key = [7_u8; 32];
        let encrypted = encrypt(&key, "provider-secret").unwrap_or_default();
        let mut bytes = encrypted.into_bytes();
        if let Some(last) = bytes.last_mut() {
            *last = if *last == b'A' { b'B' } else { b'A' };
        }
        let tampered = String::from_utf8(bytes).unwrap_or_default();
        assert!(decrypt(&key, &tampered).is_err());
    }

    #[test]
    fn secret_box_rejects_wrong_key() {
        let encrypted = encrypt(&[7_u8; 32], "provider-secret").unwrap_or_default();
        assert!(decrypt(&[8_u8; 32], &encrypted).is_err());
    }
}
