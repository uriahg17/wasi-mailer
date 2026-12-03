//! Signed HTTP webhook delivery primitives.

use std::sync::Arc;

use bytes::Bytes;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::Database;
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest, HttpResponse};
use wasi_forge::queue::QueueProducer;

type HmacSha256 = Hmac<Sha256>;

/// Maximum delivery attempts, including the initial request.
pub const MAX_ATTEMPTS: u32 = 6;

/// Returns the retry delay after a failed attempt (1-based).
#[must_use]
pub fn retry_delay_seconds(failed_attempts: u32) -> Option<u32> {
    [10, 60, 600, 3_600, 21_600]
        .get(usize::try_from(failed_attempts.saturating_sub(1)).ok()?)
        .copied()
}

/// Computes a lowercase hexadecimal HMAC-SHA256 for `timestamp.body`.
pub fn signature(secret: &str, timestamp: &str, body: &[u8]) -> Result<String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|_| ForgeError::Internal("invalid webhook signing key".to_owned()))?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Validates the endpoint scheme, allowing plain HTTP only for loopback hosts.
#[must_use]
pub fn valid_endpoint(endpoint: &str) -> bool {
    let Ok(uri) = endpoint.parse::<http::Uri>() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    if uri.scheme_str() == Some("https") {
        return true;
    }
    uri.scheme_str() == Some("http")
        && matches!(
            host.trim_matches(['[', ']']).to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "::1"
        )
}

/// Sends one signed webhook request using the runtime-neutral HTTP client.
pub async fn send(
    http: &dyn HttpClient,
    endpoint: &str,
    secret: &str,
    event: &str,
    delivery_id: &str,
    timestamp: i64,
    body: Bytes,
) -> Result<HttpResponse> {
    let timestamp = timestamp.to_string();
    let signature = signature(secret, &timestamp, &body)?;
    http.send(HttpRequest {
        method: "POST".to_owned(),
        url: endpoint.to_owned(),
        headers: vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-wasi-mailer-event".to_owned(), event.to_owned()),
            ("x-wasi-mailer-delivery".to_owned(), delivery_id.to_owned()),
            ("x-wasi-mailer-timestamp".to_owned(), timestamp),
            (
                "x-wasi-mailer-signature".to_owned(),
                format!("sha256={signature}"),
            ),
        ],
        body,
    })
    .await
}

/// Returns the configured native or Workers HTTP client.
pub fn runtime_http_client() -> Result<Arc<dyn HttpClient>> {
    #[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
    {
        return Ok(Arc::new(NativeHttpClient::new()?));
    }
    #[cfg(all(feature = "workers", target_arch = "wasm32"))]
    {
        return Ok(Arc::new(wasi_forge::http_client::WorkersHttpClient));
    }
    #[allow(unreachable_code)]
    Ok(Arc::new(wasi_forge::http_client::MemoryHttpClient::new()))
}

/// Creates and immediately attempts deliveries for all subscriptions to an event.
pub async fn dispatch_event(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    event: &str,
    payload: &serde_json::Value,
    now: i64,
) -> Result<Vec<String>> {
    let rows = db
        .query(
            "SELECT id, events_json FROM webhooks WHERE enabled = TRUE ORDER BY created_at ASC",
            &[],
        )
        .await?;
    let body = serde_json::to_string(payload)
        .map_err(|error| ForgeError::Internal(format!("serialize webhook payload: {error}")))?;
    let mut ids = Vec::new();
    for row in rows {
        let webhook_id = row.text("id")?;
        let events: Vec<String> =
            serde_json::from_str(&row.text("events_json")?).unwrap_or_default();
        if !events.iter().any(|configured| configured == event) {
            continue;
        }
        let id = generate_opaque_token("whd")?;
        db.execute(
            "INSERT INTO webhook_deliveries (id, webhook_id, event_type, payload_json, status, attempts, next_attempt_at, created_at) VALUES (?, ?, ?, ?, 'pending', 0, ?, ?)",
            &[
                wasi_forge::db::SqlValue::from(id.as_str()),
                wasi_forge::db::SqlValue::from(webhook_id.as_str()),
                wasi_forge::db::SqlValue::from(event),
                wasi_forge::db::SqlValue::from(body.as_str()),
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?;
        dispatch_delivery(db, http, secret_key, &id, now).await?;
        ids.push(id);
    }
    Ok(ids)
}

/// Attempts all webhook deliveries whose scheduled retry time has elapsed.
pub async fn retry_due(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    now: i64,
) -> Result<usize> {
    let due = db
        .query(
            "SELECT id FROM webhook_deliveries WHERE status = 'pending' AND next_attempt_at <= ? ORDER BY next_attempt_at ASC LIMIT 100",
            &[wasi_forge::db::SqlValue::from(now)],
        )
        .await?;
    let mut processed = 0;
    for row in due {
        dispatch_delivery(db, http, secret_key, &row.text("id")?, now).await?;
        processed += 1;
    }
    Ok(processed)
}

/// Enqueues scheduled retry records for the Workers `OUTBOUND_QUEUE` consumer.
pub async fn enqueue_retries(
    db: &dyn Database,
    queue: &dyn QueueProducer,
    now: i64,
) -> Result<usize> {
    let rows = db
        .query(
            "SELECT id, next_attempt_at FROM webhook_deliveries WHERE status = 'pending' AND next_attempt_at > ? ORDER BY next_attempt_at ASC LIMIT 100",
            &[wasi_forge::db::SqlValue::from(now)],
        )
        .await?;
    let mut enqueued = 0;
    for row in rows {
        let id = row.text("id")?;
        let delay = row
            .opt_i64("next_attempt_at")?
            .unwrap_or(now)
            .saturating_sub(now)
            .max(0);
        let payload = serde_json::json!({
            "kind": "webhook_retry",
            "delivery_id": id,
            "delaySeconds": delay
        });
        let bytes = serde_json::to_vec(&payload)
            .map_err(|error| ForgeError::Internal(format!("serialize webhook retry: {error}")))?;
        queue
            .enqueue("outbound", Bytes::from(bytes), Some(&id))
            .await?;
        enqueued += 1;
    }
    Ok(enqueued)
}

/// Executes one persisted delivery and records its outcome.
pub async fn dispatch_delivery(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    delivery_id: &str,
    now: i64,
) -> Result<()> {
    let row = db
        .query_one(
            "SELECT d.webhook_id, d.event_type, d.payload_json, d.attempts,
                    w.target_url, w.secret_box, w.retry_limit
             FROM webhook_deliveries d JOIN webhooks w ON w.id = d.webhook_id
             WHERE d.id = ? AND w.enabled = TRUE",
            &[wasi_forge::db::SqlValue::from(delivery_id)],
        )
        .await?
        .ok_or_else(|| ForgeError::NotFound("webhook delivery not found".to_owned()))?;
    let endpoint = row.text("target_url")?;
    let secret = crate::secret_box::decrypt(secret_key, &row.text("secret_box")?)?;
    let event = row.text("event_type")?;
    let payload = row.text("payload_json")?;
    let attempt = u32::try_from(row.i64("attempts")?)
        .unwrap_or(0)
        .saturating_add(1);
    let retry_limit = u32::try_from(row.i64("retry_limit")?).unwrap_or(MAX_ATTEMPTS);
    let response = send(
        http,
        &endpoint,
        &secret,
        &event,
        delivery_id,
        now,
        Bytes::from(payload),
    )
    .await;
    let (status, response_code, response_body, delivered_at, next_attempt) = match response {
        Ok(response) if (200..300).contains(&response.status) => (
            "delivered",
            Some(i64::from(response.status)),
            Some(
                String::from_utf8_lossy(&response.body)
                    .chars()
                    .take(1024)
                    .collect::<String>(),
            ),
            Some(now),
            None,
        ),
        Ok(response) => {
            let delay = (attempt < retry_limit.min(MAX_ATTEMPTS))
                .then(|| retry_delay_seconds(attempt))
                .flatten();
            (
                if delay.is_some() { "pending" } else { "failed" },
                Some(i64::from(response.status)),
                Some(
                    String::from_utf8_lossy(&response.body)
                        .chars()
                        .take(1024)
                        .collect::<String>(),
                ),
                None,
                delay.map(|seconds| now.saturating_add(i64::from(seconds))),
            )
        }
        Err(error) => {
            let delay = (attempt < retry_limit.min(MAX_ATTEMPTS))
                .then(|| retry_delay_seconds(attempt))
                .flatten();
            (
                if delay.is_some() { "pending" } else { "failed" },
                None,
                Some(error.public_message()),
                None,
                delay.map(|seconds| now.saturating_add(i64::from(seconds))),
            )
        }
    };
    db.execute(
        "UPDATE webhook_deliveries
         SET status = ?, attempts = ?, response_code = ?, response_body = ?,
             delivered_at = ?, next_attempt_at = ?
         WHERE id = ?",
        &[
            wasi_forge::db::SqlValue::from(status),
            wasi_forge::db::SqlValue::from(i64::from(attempt)),
            wasi_forge::db::SqlValue::from(response_code),
            wasi_forge::db::SqlValue::from(response_body),
            wasi_forge::db::SqlValue::from(delivered_at),
            wasi_forge::db::SqlValue::from(next_attempt),
            wasi_forge::db::SqlValue::from(delivery_id),
        ],
    )
    .await?;
    Ok(())
}

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
/// Native HTTP client with a fixed ten-second request timeout.
pub struct NativeHttpClient(reqwest::Client);

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
impl NativeHttpClient {
    /// Creates a rustls-backed client with a ten-second timeout.
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|error| ForgeError::Internal(format!("build HTTP client: {error}")))?;
        Ok(Self(client))
    }
}

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
#[async_trait::async_trait]
impl HttpClient for NativeHttpClient {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|error| ForgeError::BadRequest(format!("invalid HTTP method: {error}")))?;
        let mut builder = self.0.request(method, &request.url);
        for (name, value) in request.headers {
            builder = builder.header(name, value);
        }
        let response =
            builder.body(request.body).send().await.map_err(|error| {
                ForgeError::Internal(format!("webhook request failed: {error}"))
            })?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.to_string(), value.to_owned()))
            })
            .collect();
        let body = response
            .bytes()
            .await
            .map_err(|error| ForgeError::Internal(format!("read webhook response: {error}")))?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use wasi_forge::http_client::{HttpResponse, MemoryHttpClient};

    use super::{retry_delay_seconds, send, signature, valid_endpoint};

    #[test]
    fn retry_schedule_is_bounded() {
        assert_eq!(
            (1..=6).map(retry_delay_seconds).collect::<Vec<_>>(),
            vec![
                Some(10),
                Some(60),
                Some(600),
                Some(3_600),
                Some(21_600),
                None
            ]
        );
    }

    #[test]
    fn endpoints_require_https_except_loopback() {
        assert!(valid_endpoint("https://hooks.example.test/events"));
        assert!(valid_endpoint("http://localhost:8080/events"));
        assert!(!valid_endpoint("http://hooks.example.test/events"));
        assert!(!valid_endpoint("file:///etc/passwd"));
    }

    #[tokio::test]
    async fn signed_request_uses_timestamp_dot_body_hmac() {
        let http = MemoryHttpClient::new();
        let _ = http.push_response(HttpResponse {
            status: 204,
            headers: Vec::new(),
            body: Bytes::new(),
        });
        let body = Bytes::from_static(br#"{"ok":true}"#);
        let signature = signature("secret", "123", &body).unwrap_or_default();
        let response = send(
            &http,
            "https://example.test/hook",
            "secret",
            "ping",
            "d1",
            123,
            body,
        )
        .await;
        assert_eq!(response.map(|response| response.status).ok(), Some(204));
        let requests = http.recorded_requests().unwrap_or_default();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| name == "x-wasi-mailer-signature"
                    && value == &format!("sha256={signature}"))
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| name == "x-wasi-mailer-timestamp" && value == "123")
        );
    }
}
