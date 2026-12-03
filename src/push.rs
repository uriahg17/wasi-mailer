//! RFC 8291 Web Push encryption, RFC 8292 VAPID, and subscription delivery.

use std::net::IpAddr;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use hkdf::Hkdf;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlDialect, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest};

const VAPID_SETTING: &str = "web_push_vapid";
const RECORD_SIZE: u32 = 4096;

#[derive(Serialize, Deserialize)]
struct StoredVapidKeys {
    public_key: String,
    private_key_encrypted: String,
}

/// Installation VAPID key material loaded from the encrypted application setting.
pub struct VapidKeys {
    public_key: String,
    private_key: SecretKey,
}

/// Returns the installation VAPID public key, generating and storing a pair once if needed.
pub async fn vapid_public_key(
    db: &dyn Database,
    secret_key: &[u8; 32],
    now: i64,
) -> Result<String> {
    Ok(load_or_create_vapid_keys(db, secret_key, now)
        .await?
        .public_key)
}

async fn load_or_create_vapid_keys(
    db: &dyn Database,
    secret_key: &[u8; 32],
    now: i64,
) -> Result<VapidKeys> {
    let select = match db.dialect() {
        SqlDialect::Mysql => "SELECT `value` FROM app_settings WHERE `key` = ?",
        SqlDialect::Sqlite | SqlDialect::Postgres => "SELECT value FROM app_settings WHERE key = ?",
    };
    if let Some(row) = db
        .query_one(select, &[SqlValue::from(VAPID_SETTING)])
        .await?
    {
        return decode_vapid_keys(&row.text("value")?, secret_key);
    }

    let private_key = SecretKey::random(&mut OsRng);
    let public_key = private_key.public_key().to_encoded_point(false);
    let stored = StoredVapidKeys {
        public_key: URL_SAFE_NO_PAD.encode(public_key.as_bytes()),
        private_key_encrypted: crate::secret_box::encrypt(
            secret_key,
            &URL_SAFE_NO_PAD.encode(private_key.to_bytes()),
        )?,
    };
    let value = serde_json::to_string(&stored)
        .map_err(|error| ForgeError::Internal(format!("serialize VAPID keys: {error}")))?;
    let insert = match db.dialect() {
        SqlDialect::Mysql => {
            "INSERT IGNORE INTO app_settings (`key`, `value`, updated_at) VALUES (?, ?, ?)"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO NOTHING"
        }
    };
    db.execute(
        insert,
        &[
            SqlValue::from(VAPID_SETTING),
            SqlValue::from(value.as_str()),
            SqlValue::from(now),
        ],
    )
    .await?;
    let row = db
        .query_one(select, &[SqlValue::from(VAPID_SETTING)])
        .await?
        .ok_or_else(|| ForgeError::Internal("VAPID keys were not persisted".to_owned()))?;
    decode_vapid_keys(&row.text("value")?, secret_key)
}

fn decode_vapid_keys(value: &str, secret_key: &[u8; 32]) -> Result<VapidKeys> {
    let stored: StoredVapidKeys = serde_json::from_str(value)
        .map_err(|_| ForgeError::Internal("stored VAPID keys are invalid".to_owned()))?;
    let private_key = crate::secret_box::decrypt(secret_key, &stored.private_key_encrypted)
        .map_err(|_| {
            ForgeError::Internal("stored VAPID private key cannot be decrypted".to_owned())
        })?;
    let private_key = URL_SAFE_NO_PAD
        .decode(private_key)
        .map_err(|_| ForgeError::Internal("stored VAPID private key is invalid".to_owned()))?;
    let private_key = SecretKey::from_slice(&private_key)
        .map_err(|_| ForgeError::Internal("stored VAPID private key is invalid".to_owned()))?;
    let public_key = URL_SAFE_NO_PAD
        .decode(stored.public_key)
        .map_err(|_| ForgeError::Internal("stored VAPID public key is invalid".to_owned()))?;
    if private_key.public_key().to_encoded_point(false).as_bytes() != public_key {
        return Err(ForgeError::Internal(
            "stored VAPID key pair does not match".to_owned(),
        ));
    }
    Ok(VapidKeys {
        public_key: URL_SAFE_NO_PAD.encode(public_key),
        private_key,
    })
}

/// Stores a browser subscription for one user, encrypting its endpoint and auth secret at rest.
pub async fn save_subscription(
    db: &dyn Database,
    user_id: &str,
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    secret_key: &[u8; 32],
    now: i64,
) -> Result<()> {
    if !valid_push_endpoint(endpoint) {
        return Err(ForgeError::BadRequest(
            "push endpoint must be an allowed HTTPS push-service URL".to_owned(),
        ));
    }
    let public_key = decode_subscription_key(p256dh)?;
    PublicKey::from_sec1_bytes(&public_key)
        .map_err(|_| ForgeError::BadRequest("invalid subscription public key".to_owned()))?;
    let auth_bytes = decode_subscription_key(auth)?;
    if auth_bytes.len() != 16 {
        return Err(ForgeError::BadRequest(
            "invalid subscription auth secret".to_owned(),
        ));
    }
    let endpoint_hash = hex::encode(Sha256::digest(endpoint.as_bytes()));
    let encrypted_endpoint = crate::secret_box::encrypt(secret_key, endpoint)?;
    let encrypted_auth = crate::secret_box::encrypt(secret_key, auth)?;
    let id = generate_opaque_token("psub")?;
    let query = match db.dialect() {
        SqlDialect::Mysql => {
            "INSERT INTO push_subscriptions (id, user_id, endpoint, endpoint_hash, p256dh, auth_secret, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE user_id = VALUES(user_id), endpoint = VALUES(endpoint), p256dh = VALUES(p256dh), auth_secret = VALUES(auth_secret), updated_at = VALUES(updated_at)"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "INSERT INTO push_subscriptions (id, user_id, endpoint, endpoint_hash, p256dh, auth_secret, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(endpoint_hash) DO UPDATE SET user_id = excluded.user_id, endpoint = excluded.endpoint, p256dh = excluded.p256dh, auth_secret = excluded.auth_secret, updated_at = excluded.updated_at"
        }
    };
    db.execute(
        query,
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(encrypted_endpoint.as_str()),
            SqlValue::from(endpoint_hash.as_str()),
            SqlValue::from(p256dh),
            SqlValue::from(encrypted_auth.as_str()),
            SqlValue::from(now),
            SqlValue::from(now),
        ],
    )
    .await?;
    Ok(())
}

/// Removes one subscription owned by `user_id`.
pub async fn remove_subscription(db: &dyn Database, user_id: &str, endpoint: &str) -> Result<bool> {
    let endpoint_hash = hex::encode(Sha256::digest(endpoint.as_bytes()));
    Ok(db
        .execute(
            "DELETE FROM push_subscriptions WHERE user_id = ? AND endpoint_hash = ?",
            &[
                SqlValue::from(user_id),
                SqlValue::from(endpoint_hash.as_str()),
            ],
        )
        .await?
        > 0)
}

/// Delivers one JSON notification to every subscription owned by `user_id`.
///
/// Push is sent independently of realtime socket state; the service worker suppresses native
/// notifications while a WASI Mailer window is visible.
pub async fn send_to_user(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    user_id: &str,
    payload: &serde_json::Value,
    now: i64,
) -> Result<usize> {
    #[cfg(not(target_arch = "wasm32"))]
    let subject = std::env::var("WASI_MAILER_VAPID_SUBJECT").ok();
    #[cfg(target_arch = "wasm32")]
    let subject: Option<String> = None;
    send_to_user_with_subject(
        db,
        http,
        secret_key,
        user_id,
        payload,
        now,
        subject.as_deref(),
    )
    .await
}

/// Delivers a notification using an optional runtime-provided VAPID subject.
pub async fn send_to_user_with_subject(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    user_id: &str,
    payload: &serde_json::Value,
    now: i64,
    configured_subject: Option<&str>,
) -> Result<usize> {
    let subscriptions = db
        .query(
            "SELECT id, endpoint, p256dh, auth_secret FROM push_subscriptions WHERE user_id = ? ORDER BY created_at",
            &[SqlValue::from(user_id)],
        )
        .await?;
    if subscriptions.is_empty() {
        return Ok(0);
    }
    let subject = resolve_vapid_subject(db, configured_subject).await?;
    let keys = load_or_create_vapid_keys(db, secret_key, now).await?;
    let payload = serde_json::to_vec(payload)
        .map_err(|error| ForgeError::Internal(format!("serialize push payload: {error}")))?;
    let mut delivered = 0;
    for row in subscriptions {
        let id = row.text("id")?;
        let endpoint = crate::secret_box::decrypt(secret_key, &row.text("endpoint")?)?;
        let auth = crate::secret_box::decrypt(secret_key, &row.text("auth_secret")?)?;
        let p256dh = row.text("p256dh")?;
        let public_key = match decode_subscription_key(&p256dh).and_then(|bytes| {
            PublicKey::from_sec1_bytes(&bytes).map_err(|_| invalid_subscription())
        }) {
            Ok(key) => key,
            Err(error) => {
                tracing::warn!(%error, user_id, "discarding invalid push subscription");
                delete_subscription_id(db, &id, user_id).await?;
                continue;
            }
        };
        let auth = match decode_subscription_key(&auth) {
            Ok(auth) if auth.len() == 16 => auth,
            _ => {
                delete_subscription_id(db, &id, user_id).await?;
                continue;
            }
        };
        let body = encrypt_payload(&keys.private_key, &public_key, &auth, &payload)?;
        let authorization = vapid_authorization(&keys, &endpoint, now, &subject)?;
        let request = HttpRequest {
            method: "POST".to_owned(),
            url: endpoint,
            headers: vec![
                ("authorization".to_owned(), authorization),
                ("content-encoding".to_owned(), "aes128gcm".to_owned()),
                (
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                ("ttl".to_owned(), "86400".to_owned()),
                ("urgency".to_owned(), "normal".to_owned()),
            ],
            body: Bytes::from(body),
        };
        match http.send(request).await {
            Ok(response) if (200..300).contains(&response.status) => delivered += 1,
            Ok(response) if matches!(response.status, 404 | 410) => {
                delete_subscription_id(db, &id, user_id).await?;
            }
            Ok(response) => tracing::warn!(
                user_id,
                status = response.status,
                "push service rejected notification"
            ),
            Err(error) => tracing::warn!(%error, user_id, "push delivery failed"),
        }
    }
    Ok(delivered)
}

/// Resolves the VAPID contact URI from runtime configuration, general settings, or APP_URL.
pub async fn resolve_vapid_subject(
    db: &dyn Database,
    configured_subject: Option<&str>,
) -> Result<String> {
    if let Some(subject) = configured_subject
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if crate::general::is_valid_vapid_subject(subject) {
            return Ok(subject.to_owned());
        }
        return Err(ForgeError::BadRequest("invalid VAPID subject".to_owned()));
    }

    let general = crate::general::load_general(db).await?;
    if let Some(subject) = general
        .vapid_subject
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if crate::general::is_valid_vapid_subject(subject) {
            return Ok(subject.to_owned());
        }
        return Err(ForgeError::BadRequest("invalid VAPID subject".to_owned()));
    }
    let app_url = general
        .app_url
        .parse::<http::Uri>()
        .map_err(|_| ForgeError::BadRequest("invalid APP_URL".to_owned()))?;
    let host = app_url
        .host()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| ForgeError::BadRequest("APP_URL must include a host".to_owned()))?;
    let subject = format!("mailto:postmaster@{host}");
    if crate::general::is_valid_vapid_subject(&subject) {
        Ok(subject)
    } else {
        Err(ForgeError::BadRequest(
            "APP_URL host cannot be used for VAPID contact".to_owned(),
        ))
    }
}

fn valid_push_endpoint(endpoint: &str) -> bool {
    if endpoint.len() > 4096 {
        return false;
    }
    let Ok(uri) = endpoint.parse::<http::Uri>() else {
        return false;
    };
    if uri.scheme_str() != Some("https") {
        return false;
    }
    let Some(authority) = uri.authority() else {
        return false;
    };
    if authority.as_str().contains('@') || uri.port_u16().is_some_and(|port| port != 443) {
        return false;
    }
    let Some(host) = uri.host() else {
        return false;
    };
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host.parse::<IpAddr>().is_ok()
        || matches!(
            host.as_str(),
            "localhost" | "localhost.localdomain" | "ip6-localhost"
        )
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return false;
    }
    [
        "fcm.googleapis.com",
        "updates.push.services.mozilla.com",
        "push.apple.com",
        "notify.windows.com",
    ]
    .iter()
    .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
        || host == "web.push.apple.com"
}

async fn delete_subscription_id(db: &dyn Database, id: &str, user_id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM push_subscriptions WHERE id = ? AND user_id = ?",
        &[SqlValue::from(id), SqlValue::from(user_id)],
    )
    .await?;
    Ok(())
}

fn invalid_subscription() -> ForgeError {
    ForgeError::BadRequest("invalid subscription key".to_owned())
}

fn decode_subscription_key(value: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| ForgeError::BadRequest("invalid push subscription key".to_owned()))
}

fn endpoint_origin(endpoint: &str) -> Result<String> {
    let uri = endpoint
        .parse::<http::Uri>()
        .map_err(|_| ForgeError::BadRequest("invalid push endpoint".to_owned()))?;
    if uri.scheme_str() != Some("https") {
        return Err(ForgeError::BadRequest(
            "push endpoint must use HTTPS".to_owned(),
        ));
    }
    let authority = uri
        .authority()
        .ok_or_else(|| ForgeError::BadRequest("invalid push endpoint".to_owned()))?;
    let host = authority.host();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let port = uri
        .port_u16()
        .filter(|port| *port != 443)
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    Ok(format!("https://{host}{port}"))
}

fn vapid_authorization(
    keys: &VapidKeys,
    endpoint: &str,
    now: i64,
    subject: &str,
) -> Result<String> {
    let signing_key = SigningKey::from_bytes(&keys.private_key.to_bytes())
        .map_err(|_| ForgeError::Internal("invalid VAPID signing key".to_owned()))?;
    let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = serde_json::json!({
        "aud": endpoint_origin(endpoint)?,
        "exp": now.saturating_add(12 * 60 * 60),
        "sub": subject,
    });
    let claims = serde_json::to_vec(&claims)
        .map_err(|error| ForgeError::Internal(format!("serialize VAPID claims: {error}")))?;
    let signing_input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims));
    let signature: Signature = signing_key.sign(signing_input.as_bytes());
    let token = format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    );
    Ok(format!("vapid t={token}, k={}", keys.public_key))
}

fn encrypt_payload(
    sender_private: &SecretKey,
    ua_public: &PublicKey,
    auth_secret: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let mut salt = [0_u8; 16];
    OsRng
        .try_fill_bytes(&mut salt)
        .map_err(|_| ForgeError::Internal("could not generate Web Push salt".to_owned()))?;
    encrypt_payload_with_salt(sender_private, ua_public, auth_secret, plaintext, &salt)
}

fn encrypt_payload_with_salt(
    sender_private: &SecretKey,
    ua_public: &PublicKey,
    auth_secret: &[u8],
    plaintext: &[u8],
    salt: &[u8; 16],
) -> Result<Vec<u8>> {
    if auth_secret.len() != 16 {
        return Err(ForgeError::BadRequest(
            "invalid subscription auth secret".to_owned(),
        ));
    }
    let shared_secret =
        p256::ecdh::diffie_hellman(sender_private.to_nonzero_scalar(), ua_public.as_affine());
    let sender_public = sender_private.public_key().to_encoded_point(false);
    let ua_public = ua_public.to_encoded_point(false);
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public.as_bytes());
    key_info.extend_from_slice(sender_public.as_bytes());
    let hkdf = Hkdf::<Sha256>::new(Some(auth_secret), shared_secret.raw_secret_bytes());
    let mut ikm = [0_u8; 32];
    hkdf.expand(&key_info, &mut ikm)
        .map_err(|_| ForgeError::Internal("Web Push key derivation failed".to_owned()))?;

    let hkdf = Hkdf::<Sha256>::new(Some(salt), &ikm);
    let mut content_key = [0_u8; 16];
    hkdf.expand(b"Content-Encoding: aes128gcm\0", &mut content_key)
        .map_err(|_| ForgeError::Internal("Web Push content key derivation failed".to_owned()))?;
    let mut nonce = [0_u8; 12];
    hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce)
        .map_err(|_| ForgeError::Internal("Web Push nonce derivation failed".to_owned()))?;

    let cipher = Aes128Gcm::new_from_slice(&content_key)
        .map_err(|_| ForgeError::Internal("invalid Web Push content key".to_owned()))?;
    let mut padded = plaintext.to_vec();
    padded.push(2);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), padded.as_ref())
        .map_err(|_| ForgeError::Internal("Web Push payload encryption failed".to_owned()))?;

    let mut body = Vec::with_capacity(86 + ciphertext.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    let public_key = sender_public.as_bytes();
    body.push(
        u8::try_from(public_key.len())
            .map_err(|_| ForgeError::Internal("invalid Web Push public key length".to_owned()))?,
    );
    body.extend_from_slice(public_key);
    body.extend_from_slice(&ciphertext);
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::{
        VapidKeys, encrypt_payload_with_salt, endpoint_origin, valid_push_endpoint,
        vapid_authorization,
    };
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use p256::SecretKey;
    use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
    use p256::elliptic_curve::sec1::ToEncodedPoint;

    #[test]
    fn rfc8291_appendix_a_payload_matches_the_reference_vector() {
        let sender_private = secret("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
        let ua_private = secret("q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94");
        let ua_public = ua_private.public_key();
        let auth = decode("BTBZMqHH6r4Tts7J_aSIgg");
        let salt = decode("DGv6ra1nlYgDCS1FRnbzlw");
        let salt: [u8; 16] = salt.try_into().unwrap_or_default();
        let plaintext = decode("V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24");
        let body = encrypt_payload_with_salt(&sender_private, &ua_public, &auth, &plaintext, &salt)
            .unwrap_or_default();
        let sender_public = decode(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let mut expected_header = salt.to_vec();
        expected_header.extend_from_slice(&4096_u32.to_be_bytes());
        expected_header.push(65);
        expected_header.extend_from_slice(&sender_public);
        assert_eq!(&body[..86], expected_header);
        assert_eq!(
            URL_SAFE_NO_PAD.encode(&body[86..]),
            "8pfeW0KbunFT06SuDKoJH9Ql87S1QUrdirN6GcG7sFz1y1sqLgVi1VhjVkHsUoEsbI_0LpXMuGvnzQ"
        );
    }

    #[test]
    fn vapid_jwt_uses_es256_and_push_service_origin() {
        let private = secret("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
        let public_key = URL_SAFE_NO_PAD.encode(private.public_key().to_encoded_point(false));
        let keys = VapidKeys {
            public_key,
            private_key: private.clone(),
        };
        let authorization = vapid_authorization(
            &keys,
            "https://fcm.googleapis.com/send/1",
            1_700_000_000,
            "mailto:push@example.test",
        )
        .unwrap_or_default();
        let token = authorization
            .strip_prefix("vapid t=")
            .and_then(|value| value.split(", k=").next())
            .unwrap_or_default();
        let mut parts = token.split('.');
        let header = decode(parts.next().unwrap_or_default());
        let claims = decode(parts.next().unwrap_or_default());
        let signature = decode(parts.next().unwrap_or_default());
        assert!(parts.next().is_none());
        assert_eq!(header, br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap_or_default();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert_eq!(claims["exp"], 1_700_043_200_i64);
        assert_eq!(claims["sub"], "mailto:push@example.test");
        let signature = Signature::from_slice(&signature).ok();
        let verifying_key =
            VerifyingKey::from_sec1_bytes(private.public_key().to_encoded_point(false).as_bytes())
                .ok();
        let signed = token
            .rsplit_once('.')
            .map(|(input, _)| input)
            .unwrap_or_default();
        assert!(
            signature
                .zip(verifying_key)
                .is_some_and(|(signature, key)| key.verify(signed.as_bytes(), &signature).is_ok())
        );
    }

    #[test]
    fn vapid_audience_is_the_https_origin() {
        assert_eq!(
            endpoint_origin("https://push.example.test:8443/send/token").ok(),
            Some("https://push.example.test:8443".to_owned())
        );
        assert!(endpoint_origin("http://push.example.test/send/token").is_err());
    }

    #[test]
    fn push_endpoints_are_limited_to_public_known_push_services() {
        for endpoint in [
            "https://fcm.googleapis.com/send/token",
            "https://updates.push.services.mozilla.com/wpush/v2/token",
            "https://prod.push.apple.com/3/device/token",
            "https://notify.windows.com/w/?token",
            "https://web.push.apple.com/3/device/token",
            "https://tenant.fcm.googleapis.com/send/token",
        ] {
            assert!(valid_push_endpoint(endpoint), "{endpoint}");
        }
        for endpoint in [
            "http://fcm.googleapis.com/send/token",
            "https://127.0.0.1/send/token",
            "https://10.0.0.1/send/token",
            "https://[::1]/send/token",
            "https://localhost/send/token",
            "https://mail.local/send/token",
            "https://push.example.test/send/token",
            "https://fcm.googleapis.com.evil.test/send/token",
            "https://user@fcm.googleapis.com/send/token",
            "https://fcm.googleapis.com:8443/send/token",
        ] {
            assert!(!valid_push_endpoint(endpoint), "{endpoint}");
        }
    }

    fn secret(value: &str) -> SecretKey {
        let bytes = decode(value);
        SecretKey::from_slice(&bytes).unwrap_or_else(|_| SecretKey::random(&mut rand_core::OsRng))
    }

    fn decode(value: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(value).unwrap_or_default()
    }
}
