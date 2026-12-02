//! Outbound mail provider adapters (`ResendMailTransport`, Workers `send_email`).

use std::sync::Arc;

use bytes::Bytes;
use gol::config::SecretString;
use gol::error::{GolError, Result};
use gol::http_client::{HttpClient, HttpRequest};
use gol::mail::{MailTransport, OutboundEmail, SendReceipt};
use mail_parser::MessageParser;
use serde::Deserialize;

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
