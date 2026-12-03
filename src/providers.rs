//! Outbound mail provider adapters (`ResendMailTransport`, Workers `send_email`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use bytes::Bytes;
use hmac::{Hmac, Mac};
use mail_parser::MessageParser;
use serde::Deserialize;
use sha2::Sha256;
use wasi_forge::config::SecretString;
use wasi_forge::db::Database;
use wasi_forge::db::SqlValue;
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest};
use wasi_forge::mail::{MailTransport, OutboundEmail, SendReceipt};

type HmacSha256 = Hmac<Sha256>;
const SIGNATURE_WINDOW_SECS: i64 = 300;

/// Dispatches outbound mail through the transport configured for its sender domain.
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait MailTransportResolver: Send + Sync {
    /// Selects a provider for `sender_domain` and sends the message.
    async fn send_for_domain(
        &self,
        sender_domain: &str,
        email: OutboundEmail,
    ) -> Result<SendReceipt>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl<T: MailTransport + ?Sized> MailTransportResolver for T {
    async fn send_for_domain(
        &self,
        _sender_domain: &str,
        email: OutboundEmail,
    ) -> Result<SendReceipt> {
        self.send(email).await
    }
}

/// Resolves configured domain providers, with a fallback for local and system mail.
pub struct DomainTransportResolver {
    db: Option<Arc<dyn Database>>,
    fallback: Arc<dyn MailTransport>,
    providers: RwLock<HashMap<String, Arc<dyn MailTransport>>>,
    http: Option<Arc<dyn HttpClient>>,
    secret_key: [u8; 32],
}

impl DomainTransportResolver {
    /// Creates a resolver that uses `fallback` until provider adapters are registered.
    #[must_use]
    pub fn new(fallback: Arc<dyn MailTransport>) -> Self {
        Self {
            db: None,
            fallback,
            providers: RwLock::new(HashMap::new()),
            http: None,
            secret_key: crate::secret_box::key_from_secret(None),
        }
    }

    /// Creates a database-backed resolver that reads each domain's sending provider.
    #[must_use]
    pub fn with_database(db: Arc<dyn Database>, fallback: Arc<dyn MailTransport>) -> Self {
        Self {
            db: Some(db),
            fallback,
            providers: RwLock::new(HashMap::new()),
            http: None,
            secret_key: crate::secret_box::key_from_secret(None),
        }
    }

    /// Creates a resolver that decrypts per-domain provider state and uses `http`.
    #[must_use]
    pub fn with_runtime(
        db: Arc<dyn Database>,
        fallback: Arc<dyn MailTransport>,
        http: Arc<dyn HttpClient>,
        secret_key: [u8; 32],
    ) -> Self {
        Self {
            db: Some(db),
            fallback,
            providers: RwLock::new(HashMap::new()),
            http: Some(http),
            secret_key,
        }
    }

    /// Registers a reusable adapter for a provider identifier.
    pub fn register(&self, provider: &str, transport: Arc<dyn MailTransport>) -> Result<()> {
        let mut providers = self
            .providers
            .write()
            .map_err(|_| ForgeError::Internal("provider registry lock poisoned".to_owned()))?;
        providers.insert(provider.to_ascii_lowercase(), transport);
        Ok(())
    }

    async fn transport_for_domain(&self, domain: &str) -> Result<Arc<dyn MailTransport>> {
        let Some(db) = self.db.as_deref() else {
            return Ok(Arc::clone(&self.fallback));
        };
        let Some(row) = db
            .query_one(
                "SELECT id, sending_provider FROM domains WHERE lower(name) = lower(?)",
                &[SqlValue::from(domain)],
            )
            .await?
        else {
            return Ok(Arc::clone(&self.fallback));
        };
        let provider = row.text("sending_provider")?.to_ascii_lowercase();
        if provider == "memory" {
            return Ok(Arc::clone(&self.fallback));
        }
        if provider == "none" || provider.is_empty() {
            return Err(ForgeError::BadRequest(format!(
                "no sending provider is configured for `{domain}`"
            )));
        }
        if provider == "resend" {
            let registered = self
                .providers
                .read()
                .map_err(|_| ForgeError::Internal("provider registry lock poisoned".to_owned()))?
                .get(&provider)
                .cloned();
            if let Some(transport) = registered {
                return Ok(transport);
            }
            let http = self.http.as_ref().ok_or_else(|| {
                ForgeError::Internal("Resend provider HTTP client is not configured".to_owned())
            })?;
            let db = self.db.as_deref().ok_or_else(|| {
                ForgeError::Internal("Resend provider database is not configured".to_owned())
            })?;
            let state = db
                .query_one(
                    "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'resend'",
                    &[SqlValue::from(row.text("id")?.as_str())],
                )
                .await?
                .ok_or_else(|| ForgeError::BadRequest("Resend credentials are not configured".to_owned()))?;
            let clear = crate::secret_box::decrypt(&self.secret_key, &state.text("state_box")?)?;
            let credentials: serde_json::Value = serde_json::from_str(&clear)
                .map_err(|_| ForgeError::BadRequest("invalid Resend provider state".to_owned()))?;
            let api_key = credentials
                .get("api_key")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ForgeError::BadRequest("Resend API key is missing".to_owned()))?;
            return Ok(Arc::new(ResendMailTransport::new(
                Arc::clone(http),
                SecretString::new(api_key),
            )));
        }
        if provider == "ses" {
            let registered = self
                .providers
                .read()
                .map_err(|_| ForgeError::Internal("provider registry lock poisoned".to_owned()))?
                .get(&provider)
                .cloned();
            if let Some(transport) = registered {
                return Ok(transport);
            }
            let http = self.http.as_ref().ok_or_else(|| {
                ForgeError::Internal("SES provider HTTP client is not configured".to_owned())
            })?;
            let state = db
                .query_one(
                    "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'ses'",
                    &[SqlValue::from(row.text("id")?.as_str())],
                )
                .await?
                .ok_or_else(|| ForgeError::BadRequest("SES credentials are not configured".to_owned()))?;
            let clear = crate::secret_box::decrypt(&self.secret_key, &state.text("state_box")?)?;
            let value: serde_json::Value = serde_json::from_str(&clear)
                .map_err(|_| ForgeError::BadRequest("invalid SES provider state".to_owned()))?;
            let credentials = crate::aws::AwsCredentials::from_value(&value)?;
            return Ok(Arc::new(crate::aws::SesMailTransport::new(
                Arc::clone(http),
                credentials,
            )));
        }
        if provider == "smtp" {
            #[cfg(target_arch = "wasm32")]
            {
                return Err(ForgeError::BadRequest(
                    "SMTP unsupported on this runtime".to_owned(),
                ));
            }
            #[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
            {
                let db = self.db.as_deref().ok_or_else(|| {
                    ForgeError::Internal("SMTP provider database is not configured".to_owned())
                })?;
                let state = db
                    .query_one(
                        "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'smtp'",
                        &[SqlValue::from(row.text("id")?.as_str())],
                    )
                    .await?
                    .ok_or_else(|| {
                        ForgeError::BadRequest("SMTP settings are not configured".to_owned())
                    })?;
                let clear =
                    crate::secret_box::decrypt(&self.secret_key, &state.text("state_box")?)?;
                let value: serde_json::Value = serde_json::from_str(&clear).map_err(|_| {
                    ForgeError::BadRequest("invalid SMTP provider state".to_owned())
                })?;
                let settings = crate::smtp::SmtpSettings::from_value(&value)?;
                return Ok(Arc::new(crate::smtp::SmtpMailTransport::new(settings)?));
            }
            #[cfg(all(not(target_arch = "wasm32"), not(feature = "serve")))]
            {
                return Err(ForgeError::BadRequest(
                    "SMTP unsupported on this runtime".to_owned(),
                ));
            }
        }
        if provider == "cloudflare" {
            let registered = self
                .providers
                .read()
                .map_err(|_| ForgeError::Internal("provider registry lock poisoned".to_owned()))?
                .get(&provider)
                .cloned();
            if let Some(transport) = registered {
                return Ok(transport);
            }
            #[cfg(target_arch = "wasm32")]
            {
                return Err(ForgeError::BadRequest(
                    "Cloudflare EMAIL binding is not configured".to_owned(),
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let http = self.http.as_ref().ok_or_else(|| {
                    ForgeError::Internal(
                        "Cloudflare provider HTTP client is not configured".to_owned(),
                    )
                })?;
                let state = db
                    .query_one(
                        "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'cloudflare'",
                        &[SqlValue::from(row.text("id")?.as_str())],
                    )
                    .await?
                    .ok_or_else(|| {
                        ForgeError::BadRequest("Cloudflare settings are not configured".to_owned())
                    })?;
                let clear =
                    crate::secret_box::decrypt(&self.secret_key, &state.text("state_box")?)?;
                let value: serde_json::Value = serde_json::from_str(&clear).map_err(|_| {
                    ForgeError::BadRequest("invalid Cloudflare provider state".to_owned())
                })?;
                let account_id = value
                    .get("account_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        ForgeError::BadRequest("Cloudflare account ID is missing".to_owned())
                    })?;
                let api_token = value
                    .get("api_token")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        ForgeError::BadRequest("Cloudflare API token is missing".to_owned())
                    })?;
                return Ok(Arc::new(
                    crate::cloudflare_send::CloudflareMailTransport::new(
                        Arc::clone(http),
                        account_id,
                        api_token,
                    )?,
                ));
            }
        }
        self.providers
            .read()
            .map_err(|_| ForgeError::Internal("provider registry lock poisoned".to_owned()))?
            .get(&provider)
            .cloned()
            .ok_or_else(|| {
                ForgeError::Internal(format!("no transport registered for `{provider}`"))
            })
    }
}

/// Verifies Svix webhook headers using the five-minute timestamp window.
pub fn verify_svix_signature(
    secret: &str,
    message_id: &str,
    timestamp: &str,
    signature: &str,
    body: &[u8],
    now: i64,
) -> Result<()> {
    validate_timestamp(timestamp, now)?;
    let encoded = secret.strip_prefix("whsec_").unwrap_or(secret);
    let key = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .map_err(|_| ForgeError::Unauthorized("invalid Svix secret".to_owned()))?;
    let signed = [
        message_id.as_bytes(),
        b".",
        timestamp.as_bytes(),
        b".",
        body,
    ]
    .concat();
    verify_hmac(&key, &signed, signature, "invalid Svix signature")?;
    Ok(())
}

/// Verifies the signed raw-MIME relay headers using the five-minute timestamp window.
pub fn verify_relay_signature(
    secret: &[u8],
    timestamp: &str,
    signature: &str,
    body: &[u8],
    now: i64,
) -> Result<()> {
    validate_timestamp(timestamp, now)?;
    let signed = [timestamp.as_bytes(), b".", body].concat();
    let encoded = signature
        .strip_prefix("sha256=")
        .ok_or_else(|| ForgeError::Unauthorized("invalid relay signature".to_owned()))?;
    let provided = hex::decode(encoded)
        .map_err(|_| ForgeError::Unauthorized("invalid relay signature".to_owned()))?;
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|_| ForgeError::Internal("invalid relay signing key".to_owned()))?;
    mac.update(&signed);
    mac.verify_slice(&provided)
        .map_err(|_| ForgeError::Unauthorized("invalid relay signature".to_owned()))
}

fn validate_timestamp(timestamp: &str, now: i64) -> Result<()> {
    let timestamp = timestamp
        .parse::<i64>()
        .map_err(|_| ForgeError::Unauthorized("invalid webhook timestamp".to_owned()))?;
    if timestamp.abs_diff(now) > SIGNATURE_WINDOW_SECS as u64 {
        return Err(ForgeError::Unauthorized(
            "webhook timestamp is outside the allowed window".to_owned(),
        ));
    }
    Ok(())
}

fn verify_hmac(key: &[u8], body: &[u8], signature: &str, message: &str) -> Result<()> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|_| ForgeError::Internal("invalid webhook signing key".to_owned()))?;
    mac.update(body);
    for candidate in signature.split_ascii_whitespace().filter_map(|part| {
        part.strip_prefix("v1,")
            .and_then(|encoded| STANDARD.decode(encoded).ok())
    }) {
        if mac.clone().verify_slice(&candidate).is_ok() {
            return Ok(());
        }
    }
    Err(ForgeError::Unauthorized(message.to_owned()))
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransportResolver for DomainTransportResolver {
    async fn send_for_domain(
        &self,
        sender_domain: &str,
        email: OutboundEmail,
    ) -> Result<SendReceipt> {
        self.transport_for_domain(sender_domain)
            .await?
            .send(email)
            .await
    }
}

/// Resend REST API outbound mail transport built over [`wasi_forge::http_client::HttpClient`].
pub struct ResendMailTransport {
    http: Arc<dyn HttpClient>,
    api_key: SecretString,
    endpoint: String,
}

impl ResendMailTransport {
    /// Default Resend API endpoint.
    pub const DEFAULT_ENDPOINT: &'static str = "https://api.resend.com/emails";

    /// Creates a [`ResendMailTransport`] targeting [`Self::DEFAULT_ENDPOINT`].
    #[must_use]
    pub fn new(http: Arc<dyn HttpClient>, api_key: SecretString) -> Self {
        Self {
            http,
            api_key,
            endpoint: Self::DEFAULT_ENDPOINT.to_owned(),
        }
    }

    /// Overrides the API endpoint (useful for local mocks or self-hosted relays).
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }
}

#[derive(Debug, Deserialize)]
struct ResendResponse {
    id: String,
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransport for ResendMailTransport {
    async fn send(&self, email: OutboundEmail) -> Result<SendReceipt> {
        let parsed = MessageParser::default().parse(email.raw_mime.as_ref());
        let subject = parsed
            .as_ref()
            .and_then(|m| m.subject())
            .unwrap_or("(no subject)")
            .to_owned();
        let text = parsed
            .as_ref()
            .and_then(|m| m.body_text(0))
            .map(|c| c.into_owned())
            .unwrap_or_default();
        let html = parsed
            .as_ref()
            .and_then(|m| m.body_html(0))
            .map(|c| c.into_owned());

        let mut payload = serde_json::json!({
            "from": email.envelope_from,
            "to": email.envelope_to,
            "subject": subject,
            "text": text,
            "headers": {
                "Message-ID": email.message_id,
            }
        });
        if let Some(h) = html
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("html".to_owned(), serde_json::Value::String(h));
        }

        let body = serde_json::to_vec(&payload)
            .map_err(|e| ForgeError::Internal(format!("serialize resend payload failed: {e}")))?;

        let resp = self
            .http
            .send(HttpRequest {
                method: "POST".to_owned(),
                url: self.endpoint.clone(),
                headers: vec![
                    (
                        "authorization".to_owned(),
                        format!("Bearer {}", self.api_key.expose()),
                    ),
                    ("content-type".to_owned(), "application/json".to_owned()),
                ],
                body: Bytes::from(body),
            })
            .await?;

        if resp.status == 429 {
            return Err(ForgeError::TooManyRequests {
                retry_after_secs: 60,
            });
        }
        if !(200..300).contains(&resp.status) {
            return Err(ForgeError::Internal(format!(
                "resend API returned HTTP {}",
                resp.status
            )));
        }

        let parsed_resp: ResendResponse = serde_json::from_slice(&resp.body)
            .map_err(|e| ForgeError::Internal(format!("invalid resend response json: {e}")))?;
        Ok(SendReceipt {
            provider_message_id: parsed_resp.id,
        })
    }
}
