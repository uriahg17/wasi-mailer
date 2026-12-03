//! RFC 6238 TOTP MFA, single-use recovery codes, and WebAuthn assertion verification.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature as P256Signature, VerifyingKey as P256VerifyingKey};
use p256::pkcs8::DecodePublicKey as P256DecodePublicKey;
use rsa::RsaPublicKey;
use rsa::pkcs1v15::VerifyingKey as RsaVerifyingKey;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use wasi_forge::auth::password::{generate_opaque_token, hash_token_sha256};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};

type HmacSha1 = Hmac<Sha1>;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Encodes raw bytes into unpadded RFC 4648 Base32.
#[must_use]
pub fn base32_encode(input: &[u8]) -> String {
    let mut out = String::new();
    let mut bits: u32 = 0;
    let mut val: u32 = 0;
    for &b in input {
        val = (val << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((val >> bits) & 0x1f) as usize;
            out.push(char::from(BASE32_ALPHABET[idx]));
        }
    }
    if bits > 0 {
        let idx = ((val << (5 - bits)) & 0x1f) as usize;
        out.push(char::from(BASE32_ALPHABET[idx]));
    }
    out
}

/// Decodes RFC 4648 Base32 (case-insensitive, ignores spaces/hyphens/padding).
#[must_use]
pub fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut bits: u32 = 0;
    let mut val: u32 = 0;
    for ch in input.bytes() {
        if ch == b'=' || ch == b' ' || ch == b'-' {
            continue;
        }
        let digit = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => u32::from(ch.to_ascii_uppercase() - b'A'),
            b'2'..=b'7' => u32::from(ch - b'2' + 26),
            _ => return None,
        };
        val = (val << 5) | digit;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((val >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// Computes a 6-digit RFC 6238 TOTP code (SHA-1, 30-second period).
pub fn generate_totp(secret_bytes: &[u8], unix_secs: i64) -> Result<String> {
    let counter = u64::try_from(unix_secs.max(0)).unwrap_or(0) / 30;
    let mut mac = HmacSha1::new_from_slice(secret_bytes)
        .map_err(|_| ForgeError::Internal("invalid hmac key".to_owned()))?;
    mac.update(&counter.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = usize::from(hash[19] & 0x0f);
    let bin_code = (u32::from(hash[offset] & 0x7f) << 24)
        | (u32::from(hash[offset + 1]) << 16)
        | (u32::from(hash[offset + 2]) << 8)
        | u32::from(hash[offset + 3]);
    let otp = bin_code % 1_000_000;
    Ok(format!("{otp:06}"))
}

/// Verifies a 6-digit TOTP code allowing `+/- 1` 30-second step clock skew using constant-time comparison.
pub fn verify_totp(secret_b32: &str, code: &str, now_unix: i64) -> Result<bool> {
    let clean = code.trim();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(false);
    }
    let Some(secret_bytes) = base32_decode(secret_b32) else {
        return Ok(false);
    };
    for skew in [-30_i64, 0, 30] {
        let expected = generate_totp(&secret_bytes, now_unix.saturating_add(skew))?;
        if bool::from(expected.as_bytes().ct_eq(clean.as_bytes())) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Response returned when enrolling TOTP MFA.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TotpEnrollment {
    /// Base32-encoded shared secret.
    pub secret_b32: String,
    /// Standard `otpauth://totp/...` provisioning URI.
    pub otpauth_uri: String,
    /// Single-use recovery codes (shown once; only SHA-256 hashes are stored).
    pub recovery_codes: Vec<String>,
}

/// Enrolls a user in TOTP MFA (disabled until verified with a live code) and generates 8 recovery codes.
pub async fn enroll_totp(
    db: &dyn Database,
    user_id: &str,
    user_email: &str,
    now_unix: i64,
) -> Result<TotpEnrollment> {
    let raw_secret = generate_opaque_token("totp")?;
    let secret_b32 = base32_encode(&raw_secret.as_bytes()[..20]);
    let otpauth_uri = format!(
        "otpauth://totp/WASI%20Mailer:{user_email}?secret={secret_b32}&issuer=WASI%20Mailer&digits=6&period=30"
    );

    db.execute(
        "INSERT INTO user_mfa (user_id, totp_secret_b32, enabled, created_at, verified_at)
         VALUES (?, ?, 0, ?, NULL)
         ON CONFLICT(user_id) DO UPDATE SET
            totp_secret_b32 = excluded.totp_secret_b32,
            enabled = 0,
            created_at = excluded.created_at,
            verified_at = NULL",
        &[
            SqlValue::from(user_id),
            SqlValue::from(secret_b32.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    // Replace existing recovery codes
    db.execute(
        "DELETE FROM mfa_recovery_codes WHERE user_id = ?",
        &[SqlValue::from(user_id)],
    )
    .await?;

    let mut recovery_codes = Vec::with_capacity(8);
    for _ in 0..8 {
        let code = generate_opaque_token("rec")?;
        let short_code = code[..14].to_owned();
        let rec_id = generate_opaque_token("rcid")?;
        let hash = hash_token_sha256(&short_code);
        db.execute(
            "INSERT INTO mfa_recovery_codes (id, user_id, code_hash, used_at) VALUES (?, ?, ?, NULL)",
            &[
                SqlValue::from(rec_id.as_str()),
                SqlValue::from(user_id),
                SqlValue::from(hash.as_str()),
            ],
        )
        .await?;
        recovery_codes.push(short_code);
    }

    Ok(TotpEnrollment {
        secret_b32,
        otpauth_uri,
        recovery_codes,
    })
}

/// Verifies a TOTP code and marks MFA enabled for `user_id`.
pub async fn verify_and_enable_totp(
    db: &dyn Database,
    user_id: &str,
    code: &str,
    now_unix: i64,
) -> Result<bool> {
    let Some(row) = db
        .query_one(
            "SELECT totp_secret_b32 FROM user_mfa WHERE user_id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("mfa enrollment not found".to_owned()));
    };
    let secret = row.text("totp_secret_b32")?;
    if !verify_totp(&secret, code, now_unix)? {
        return Ok(false);
    }
    db.execute(
        "UPDATE user_mfa SET enabled = 1, verified_at = ? WHERE user_id = ?",
        &[SqlValue::from(now_unix), SqlValue::from(user_id)],
    )
    .await?;
    Ok(true)
}

/// Verifies either a live TOTP code or a single-use recovery code (consuming it if matched).
pub async fn verify_mfa_or_recovery(
    db: &dyn Database,
    user_id: &str,
    code: &str,
    now_unix: i64,
) -> Result<bool> {
    if let Some(row) = db
        .query_one(
            "SELECT totp_secret_b32, enabled FROM user_mfa WHERE user_id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
        && row.bool("enabled")?
        && verify_totp(&row.text("totp_secret_b32")?, code, now_unix)?
    {
        return Ok(true);
    }

    let hash = hash_token_sha256(code.trim());
    let updated = db
        .execute(
            "UPDATE mfa_recovery_codes SET used_at = ?
             WHERE user_id = ? AND code_hash = ? AND used_at IS NULL",
            &[
                SqlValue::from(now_unix),
                SqlValue::from(user_id),
                SqlValue::from(hash.as_str()),
            ],
        )
        .await?;
    Ok(updated > 0)
}

/// Replaces enabled-account recovery codes and returns the new codes once.
pub async fn regenerate_recovery_codes(db: &dyn Database, user_id: &str) -> Result<Vec<String>> {
    let Some(row) = db
        .query_one(
            "SELECT enabled FROM user_mfa WHERE user_id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
    else {
        return Err(ForgeError::Conflict("TOTP is not enabled".to_owned()));
    };
    if !row.bool("enabled")? {
        return Err(ForgeError::Conflict("TOTP is not enabled".to_owned()));
    }
    db.execute(
        "DELETE FROM mfa_recovery_codes WHERE user_id = ?",
        &[SqlValue::from(user_id)],
    )
    .await?;
    let mut codes = Vec::with_capacity(8);
    for _ in 0..8 {
        let generated = generate_opaque_token("rec")?;
        let code = generated[..14].to_owned();
        let id = generate_opaque_token("rcid")?;
        let hash = hash_token_sha256(&code);
        db.execute(
            "INSERT INTO mfa_recovery_codes (id, user_id, code_hash, used_at) VALUES (?, ?, ?, NULL)",
            &[
                SqlValue::from(id.as_str()),
                SqlValue::from(user_id),
                SqlValue::from(hash.as_str()),
            ],
        )
        .await?;
        codes.push(code);
    }
    Ok(codes)
}

/// Issued WebAuthn/Passkey challenge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyChallenge {
    /// Opaque challenge string.
    pub challenge: String,
    /// Purpose (`"register"` or `"authenticate"`).
    pub purpose: String,
    /// Expiration Unix timestamp.
    pub expires_at: i64,
}

/// Registered passkey credential metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyCredential {
    /// Credential ID.
    pub credential_id: String,
    /// User-assigned label (e.g. `"YubiKey 5"`).
    pub label: String,
    /// Signature counter.
    pub sign_count: i64,
}

/// Issues a 5-minute WebAuthn challenge for `user_id`.
pub async fn issue_passkey_challenge(
    db: &dyn Database,
    user_id: &str,
    purpose: &str,
    now_unix: i64,
) -> Result<PasskeyChallenge> {
    let challenge = generate_opaque_token("pkc")?;
    let expires_at = now_unix.saturating_add(300);
    db.execute(
        "INSERT INTO webauthn_challenges (challenge, user_id, purpose, expires_at) VALUES (?, ?, ?, ?)",
        &[
            SqlValue::from(challenge.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(purpose),
            SqlValue::from(expires_at),
        ],
    )
    .await?;
    Ok(PasskeyChallenge {
        challenge,
        purpose: purpose.to_owned(),
        expires_at,
    })
}

/// Request payload for registering a passkey credential against an active challenge.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RegisterPasskeyInput {
    /// Previously issued challenge.
    pub challenge: String,
    /// Credential ID from WebAuthn authenticator.
    pub credential_id: String,
    /// Human-readable label.
    pub label: String,
    /// Base64url-encoded SubjectPublicKeyInfo DER from `AuthenticatorAttestationResponse.getPublicKey()`.
    pub public_key_cose: String,
}

/// WebAuthn assertion payload returned by `navigator.credentials.get`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PasskeyAssertionInput {
    /// Challenge token issued for this login or MFA attempt.
    pub challenge: String,
    /// Base64url-encoded credential ID.
    pub credential_id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json: String,
    /// Base64url-encoded authenticator data.
    pub authenticator_data: String,
    /// Base64url-encoded signature.
    pub signature: String,
}

/// Verified assertion identity and challenge purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyAssertionResult {
    /// User who owns the credential.
    pub user_id: String,
    /// Either `login_assertion` or `mfa_assertion`.
    pub purpose: String,
}

#[derive(Deserialize)]
struct WebAuthnClientData {
    #[serde(rename = "type")]
    data_type: String,
    challenge: String,
    origin: String,
}

/// Verifies and consumes a WebAuthn assertion, including its one-time challenge and counter.
pub async fn verify_passkey_assertion(
    db: &dyn Database,
    input: &PasskeyAssertionInput,
    expected_origin: &str,
    rp_id: &str,
    now_unix: i64,
) -> Result<PasskeyAssertionResult> {
    let unauthorized = || ForgeError::Unauthorized("invalid passkey assertion".to_owned());
    let challenge_row = db
        .query_one(
            "SELECT user_id, purpose FROM webauthn_challenges
             WHERE challenge = ? AND expires_at > ?",
            &[
                SqlValue::from(input.challenge.as_str()),
                SqlValue::from(now_unix),
            ],
        )
        .await?
        .ok_or_else(unauthorized)?;
    let user_id = challenge_row.text("user_id")?;
    let purpose = challenge_row.text("purpose")?;
    if purpose != "login_assertion" && purpose != "mfa_assertion" {
        return Err(unauthorized());
    }

    let client_data = URL_SAFE_NO_PAD
        .decode(&input.client_data_json)
        .map_err(|_| unauthorized())?;
    let client: WebAuthnClientData =
        serde_json::from_slice(&client_data).map_err(|_| unauthorized())?;
    let supplied_challenge = URL_SAFE_NO_PAD
        .decode(client.challenge)
        .map_err(|_| unauthorized())?;
    if client.data_type != "webauthn.get"
        || client.origin != expected_origin
        || supplied_challenge != input.challenge.as_bytes()
    {
        return Err(unauthorized());
    }

    let authenticator_data = URL_SAFE_NO_PAD
        .decode(&input.authenticator_data)
        .map_err(|_| unauthorized())?;
    if authenticator_data.len() < 37 {
        return Err(unauthorized());
    }
    let expected_rp_hash = Sha256::digest(rp_id.as_bytes());
    if authenticator_data[..32] != expected_rp_hash[..]
        || authenticator_data[32] & 0x01 == 0
        || authenticator_data[32] & 0x04 == 0
    {
        return Err(unauthorized());
    }
    let sign_count = u32::from_be_bytes([
        authenticator_data[33],
        authenticator_data[34],
        authenticator_data[35],
        authenticator_data[36],
    ]);

    let credential = db
        .query_one(
            "SELECT public_key_cose, sign_count FROM passkey_credentials
             WHERE credential_id = ? AND user_id = ?",
            &[
                SqlValue::from(input.credential_id.as_str()),
                SqlValue::from(user_id.as_str()),
            ],
        )
        .await?
        .ok_or_else(unauthorized)?;
    if i64::from(sign_count) <= credential.i64("sign_count")? {
        return Err(unauthorized());
    }
    let public_key = URL_SAFE_NO_PAD
        .decode(credential.text("public_key_cose")?)
        .map_err(|_| unauthorized())?;
    let signature = URL_SAFE_NO_PAD
        .decode(&input.signature)
        .map_err(|_| unauthorized())?;
    let client_hash = Sha256::digest(&client_data);
    let mut signed_data = Vec::with_capacity(authenticator_data.len() + client_hash.len());
    signed_data.extend_from_slice(&authenticator_data);
    signed_data.extend_from_slice(&client_hash);

    let valid_signature = if let Ok(key) = P256VerifyingKey::from_public_key_der(&public_key) {
        let signature = P256Signature::from_der(&signature).map_err(|_| unauthorized())?;
        key.verify(&signed_data, &signature).is_ok()
    } else if let Ok(key) = RsaPublicKey::from_public_key_der(&public_key) {
        let signature =
            rsa::pkcs1v15::Signature::try_from(signature.as_slice()).map_err(|_| unauthorized())?;
        RsaVerifyingKey::<Sha256>::new(key)
            .verify(&signed_data, &signature)
            .is_ok()
    } else {
        false
    };
    if !valid_signature {
        return Err(unauthorized());
    }

    let updated = db
        .execute(
            "UPDATE passkey_credentials SET sign_count = ?
             WHERE credential_id = ? AND user_id = ? AND sign_count < ?",
            &[
                SqlValue::from(i64::from(sign_count)),
                SqlValue::from(input.credential_id.as_str()),
                SqlValue::from(user_id.as_str()),
                SqlValue::from(i64::from(sign_count)),
            ],
        )
        .await?;
    let consumed = db
        .execute(
            "DELETE FROM webauthn_challenges WHERE challenge = ? AND expires_at > ?",
            &[
                SqlValue::from(input.challenge.as_str()),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    if updated != 1 || consumed != 1 {
        return Err(unauthorized());
    }
    Ok(PasskeyAssertionResult { user_id, purpose })
}

/// Consumes the challenge and stores the passkey credential for `user_id`.
pub async fn register_passkey(
    db: &dyn Database,
    user_id: &str,
    input: &RegisterPasskeyInput,
    now_unix: i64,
) -> Result<PasskeyCredential> {
    let deleted = db
        .execute(
            "DELETE FROM webauthn_challenges
             WHERE challenge = ? AND user_id = ? AND purpose = 'register' AND expires_at >= ?",
            &[
                SqlValue::from(input.challenge.as_str()),
                SqlValue::from(user_id),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    if deleted == 0 {
        return Err(ForgeError::BadRequest(
            "invalid or expired passkey challenge".to_owned(),
        ));
    }
    db.execute(
        "INSERT INTO passkey_credentials (credential_id, user_id, label, public_key_cose, sign_count, created_at)
         VALUES (?, ?, ?, ?, 0, ?)",
        &[
            SqlValue::from(input.credential_id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(input.label.trim()),
            SqlValue::from(input.public_key_cose.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    Ok(PasskeyCredential {
        credential_id: input.credential_id.clone(),
        label: input.label.trim().to_owned(),
        sign_count: 0,
    })
}

/// Lists registered passkey credentials for `user_id`.
pub async fn list_passkeys(db: &dyn Database, user_id: &str) -> Result<Vec<PasskeyCredential>> {
    let rows = db
        .query(
            "SELECT credential_id, label, sign_count FROM passkey_credentials WHERE user_id = ? ORDER BY created_at ASC",
            &[SqlValue::from(user_id)],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(PasskeyCredential {
            credential_id: r.text("credential_id")?,
            label: r.text("label")?,
            sign_count: r.i64("sign_count")?,
        });
    }
    Ok(out)
}
