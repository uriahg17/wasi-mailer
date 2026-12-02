//! Outbound mail provider adapters (`ResendMailTransport`, Workers `send_email`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock;

use bytes::Bytes;
use gol::config::SecretString;
use gol::db::Database;
use gol::db::SqlValue;
use gol::error::{GolError, Result};
use gol::http_client::{HttpClient, HttpRequest};
use gol::mail::{MailTransport, OutboundEmail, SendReceipt};
use mail_parser::MessageParser;
use serde::Deserialize;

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
}

impl DomainTransportResolver {
    /// Creates a resolver that uses `fallback` until provider adapters are registered.
    #[must_use]
    pub fn new(fallback: Arc<dyn MailTransport>) -> Self {
        Self {
            db: None,
            fallback,
            providers: RwLock::new(HashMap::new()),
        }
    }

    /// Creates a database-backed resolver that reads each domain's sending provider.
    #[must_use]
    pub fn with_database(db: Arc<dyn Database>, fallback: Arc<dyn MailTransport>) -> Self {
        Self {
            db: Some(db),
            fallback,
            providers: RwLock::new(HashMap::new()),
        }
    }

    /// Registers a reusable adapter for a provider identifier.
    pub fn register(&self, provider: &str, transport: Arc<dyn MailTransport>) -> Result<()> {
        let mut providers = self
            .providers
            .write()
            .map_err(|_| GolError::Internal("provider registry lock poisoned".to_owned()))?;
        providers.insert(provider.to_ascii_lowercase(), transport);
        Ok(())
    }

    async fn transport_for_domain(&self, domain: &str) -> Result<Arc<dyn MailTransport>> {
        let Some(db) = self.db.as_deref() else {
            return Ok(Arc::clone(&self.fallback));
        };
        let Some(row) = db
            .query_one(
                "SELECT sending_provider FROM domains WHERE lower(name) = lower(?)",
                &[SqlValue::from(domain)],
            )
            .await?
        else {
            return Ok(Arc::clone(&self.fallback));
        };
        let provider = row.text("sending_provider")?.to_ascii_lowercase();
        if provider.is_empty() || provider == "none" {
            return Ok(Arc::clone(&self.fallback));
        }
        self.providers
            .read()
            .map_err(|_| GolError::Internal("provider registry lock poisoned".to_owned()))?
            .get(&provider)
            .cloned()
            .ok_or_else(|| GolError::Internal(format!("no transport registered for `{provider}`")))
    }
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

/// Resend REST API outbound mail transport built over [`gol::http_client::HttpClient`].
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
            .map_err(|e| GolError::Internal(format!("serialize resend payload failed: {e}")))?;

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
            return Err(GolError::TooManyRequests {
                retry_after_secs: 60,
            });
        }
        if !(200..300).contains(&resp.status) {
            return Err(GolError::Internal(format!(
                "resend API returned HTTP {}",
                resp.status
            )));
        }

        let parsed_resp: ResendResponse = serde_json::from_slice(&resp.body)
            .map_err(|e| GolError::Internal(format!("invalid resend response json: {e}")))?;
        Ok(SendReceipt {
            provider_message_id: parsed_resp.id,
        })
    }
}
