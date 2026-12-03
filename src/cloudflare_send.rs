//! Native Cloudflare Email Sending REST transport.

use std::sync::Arc;

use bytes::Bytes;
use serde::Deserialize;
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest};
use wasi_forge::mail::{MailTransport, OutboundEmail, SendReceipt};

/// Cloudflare Email Sending REST API adapter for native deployments.
pub struct CloudflareMailTransport {
    http: Arc<dyn HttpClient>,
    account_id: String,
    api_token: String,
    endpoint: String,
}

#[derive(Deserialize)]
struct CloudflareResponse {
    #[serde(default)]
    success: bool,
    result: Option<CloudflareSendResult>,
}

#[derive(Deserialize)]
struct CloudflareSendResult {
    message_id: String,
}

impl CloudflareMailTransport {
    /// Default Cloudflare API endpoint.
    pub const API_ENDPOINT: &'static str = "https://api.cloudflare.com/client/v4";

    /// Creates a REST adapter for an account and API token.
    pub fn new(
        http: Arc<dyn HttpClient>,
        account_id: impl Into<String>,
        api_token: impl Into<String>,
    ) -> Result<Self> {
        let account_id = account_id.into();
        let api_token = api_token.into();
        if account_id.is_empty()
            || !account_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || api_token.trim().is_empty()
        {
            return Err(ForgeError::BadRequest(
                "Cloudflare account ID and API token are required".to_owned(),
            ));
        }
        Ok(Self {
            http,
            account_id,
            api_token,
            endpoint: Self::API_ENDPOINT.to_owned(),
        })
    }

    /// Overrides the REST API origin for isolated tests.
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into().trim_end_matches('/').to_owned();
        self
    }

    /// Checks an API token using Cloudflare's token verification endpoint.
    pub async fn validate_token(http: &dyn HttpClient, api_token: &str) -> Result<()> {
        if api_token.trim().is_empty() {
            return Err(ForgeError::BadRequest(
                "Cloudflare API token is required".to_owned(),
            ));
        }
        let response = http
            .send(HttpRequest {
                method: "GET".to_owned(),
                url: format!("{}/user/tokens/verify", Self::API_ENDPOINT),
                headers: vec![("authorization".to_owned(), format!("Bearer {api_token}"))],
                body: Bytes::new(),
            })
            .await?;
        let valid = (200..300).contains(&response.status)
            && serde_json::from_slice::<serde_json::Value>(&response.body)
                .ok()
                .and_then(|payload| payload.get("success").and_then(serde_json::Value::as_bool))
                == Some(true);
        if !valid {
            return Err(ForgeError::BadRequest(
                "Cloudflare API token validation failed".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransport for CloudflareMailTransport {
    async fn send(&self, email: OutboundEmail) -> Result<SendReceipt> {
        if email.envelope_to.is_empty() {
            return Err(ForgeError::BadRequest(
                "outbound email must have at least one recipient".to_owned(),
            ));
        }
        let url = format!(
            "{}/accounts/{}/email/sending/send_raw",
            self.endpoint, self.account_id
        );
        let payload = serde_json::json!({
            "from": email.envelope_from,
            "recipients": email.envelope_to,
            "mime_message": String::from_utf8_lossy(&email.raw_mime),
        });
        let body = serde_json::to_vec(&payload).map_err(|error| {
            ForgeError::Internal(format!("serialize Cloudflare email: {error}"))
        })?;
        let response = self
            .http
            .send(HttpRequest {
                method: "POST".to_owned(),
                url,
                headers: vec![
                    (
                        "authorization".to_owned(),
                        format!("Bearer {}", self.api_token),
                    ),
                    ("content-type".to_owned(), "application/json".to_owned()),
                ],
                body: Bytes::from(body),
            })
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(ForgeError::Internal(format!(
                "Cloudflare email send failed with HTTP {}",
                response.status
            )));
        }
        let result: CloudflareResponse = serde_json::from_slice(&response.body)
            .map_err(|_| ForgeError::Internal("invalid Cloudflare email response".to_owned()))?;
        if !result.success {
            return Err(ForgeError::Internal(
                "Cloudflare email send was not successful".to_owned(),
            ));
        }
        let message_id = result
            .result
            .map(|result| result.message_id)
            .filter(|message_id| !message_id.is_empty())
            .ok_or_else(|| {
                ForgeError::Internal("Cloudflare response omitted message_id".to_owned())
            })?;
        Ok(SendReceipt {
            provider_message_id: message_id,
        })
    }
}
