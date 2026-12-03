//! Cloudflare zone, DNS, and Email Routing API client.

use std::sync::Arc;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use wasi_forge::http_client::{HttpClient, HttpRequest, HttpResponse};

const API_BASE: &str = "https://api.cloudflare.com/client/v4";

/// Typed Cloudflare API failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudflareApiError {
    /// The API token was empty.
    MissingToken,
    /// The API rejected the token.
    Unauthorized,
    /// The API token lacks permissions.
    Forbidden,
    /// The requested zone, record, or rule does not exist.
    NotFound,
    /// Cloudflare rate-limited the request.
    RateLimited,
    /// Cloudflare returned a non-success status or an API error.
    Api {
        /// HTTP response status.
        status: u16,
        /// Optional Cloudflare-specific error code.
        code: Option<u64>,
        /// Sanitized error text returned by Cloudflare.
        message: String,
    },
    /// The HTTP client failed before receiving a response.
    Transport,
    /// The API returned a response that could not be decoded.
    Decode,
}

impl std::fmt::Display for CloudflareApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingToken => formatter.write_str("Cloudflare API token is not configured"),
            Self::Unauthorized => formatter.write_str("Cloudflare rejected the API token"),
            Self::Forbidden => {
                formatter.write_str("Cloudflare API token lacks required permissions")
            }
            Self::NotFound => formatter.write_str("Cloudflare resource was not found"),
            Self::RateLimited => formatter.write_str("Cloudflare API rate limit was exceeded"),
            Self::Api {
                status,
                code,
                message,
            } => {
                if let Some(code) = code {
                    write!(
                        formatter,
                        "Cloudflare API returned HTTP {status} (code {code}): {message}"
                    )
                } else {
                    write!(
                        formatter,
                        "Cloudflare API returned HTTP {status}: {message}"
                    )
                }
            }
            Self::Transport => formatter.write_str("Cloudflare API request failed"),
            Self::Decode => formatter.write_str("Cloudflare API response was invalid"),
        }
    }
}

impl std::error::Error for CloudflareApiError {}

/// Cloudflare zone details used by the domain administration UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Zone {
    /// Zone identifier.
    pub id: String,
    /// DNS zone name.
    pub name: String,
    /// Current Cloudflare zone status.
    #[serde(default)]
    pub status: String,
}

/// Cloudflare DNS record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsRecord {
    /// DNS record identifier (omitted when creating a record).
    #[serde(default)]
    pub id: String,
    /// DNS record type such as `MX` or `TXT`.
    #[serde(rename = "type")]
    pub record_type: String,
    /// Fully-qualified DNS record name.
    pub name: String,
    /// DNS record content.
    pub content: String,
    /// DNS TTL in seconds; zero means automatic.
    #[serde(default)]
    pub ttl: u32,
    /// Whether Cloudflare proxies the record.
    #[serde(default)]
    pub proxied: bool,
    /// MX priority, when applicable.
    #[serde(default)]
    pub priority: Option<u16>,
}

/// Email Routing rule and its Cloudflare match/action payloads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmailRoutingRule {
    /// Rule identifier.
    #[serde(default)]
    pub id: String,
    /// Optional rule label.
    #[serde(default)]
    pub name: String,
    /// Whether the rule is enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Matchers configured on the rule.
    #[serde(default)]
    pub matchers: Vec<serde_json::Value>,
    /// Actions configured on the rule.
    #[serde(default)]
    pub actions: Vec<serde_json::Value>,
}

/// Cloudflare Email Routing status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailRoutingStatus {
    /// Whether Email Routing is enabled for the zone.
    #[serde(default)]
    pub enabled: bool,
    /// Provider status when present.
    #[serde(default)]
    pub status: String,
}

/// Authenticated Cloudflare API client. Debug output intentionally excludes its token.
pub struct CloudflareApi {
    http: Arc<dyn HttpClient>,
    token: String,
    endpoint: String,
}

impl std::fmt::Debug for CloudflareApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CloudflareApi")
            .field("token", &"[REDACTED]")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl CloudflareApi {
    /// Creates an API client using the production Cloudflare API endpoint.
    pub fn new(
        http: Arc<dyn HttpClient>,
        token: impl Into<String>,
    ) -> Result<Self, CloudflareApiError> {
        Self::with_endpoint(http, token, API_BASE)
    }

    /// Creates an API client with an alternate endpoint for isolated tests.
    pub fn with_endpoint(
        http: Arc<dyn HttpClient>,
        token: impl Into<String>,
        endpoint: &str,
    ) -> Result<Self, CloudflareApiError> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err(CloudflareApiError::MissingToken);
        }
        Ok(Self {
            http,
            token,
            endpoint: endpoint.trim_end_matches('/').to_owned(),
        })
    }

    /// Finds the first Cloudflare zone with the exact DNS name.
    pub async fn zone_by_name(&self, name: &str) -> Result<Option<Zone>, CloudflareApiError> {
        let value = self
            .request(
                "GET",
                &format!("/zones?name={}&per_page=1", query_component(name)),
                None,
            )
            .await?;
        let zones: Vec<Zone> = decode_result(value)?;
        Ok(zones
            .into_iter()
            .find(|zone| zone.name.eq_ignore_ascii_case(name)))
    }

    /// Returns Cloudflare Email Routing status for a zone.
    pub async fn email_routing_status(
        &self,
        zone_id: &str,
    ) -> Result<EmailRoutingStatus, CloudflareApiError> {
        let value = self
            .request(
                "GET",
                &format!("/zones/{}/email/routing", path_segment(zone_id)),
                None,
            )
            .await?;
        decode_result(value)
    }

    /// Enables Cloudflare Email Routing and its managed DNS records.
    pub async fn enable_email_routing(&self, zone_id: &str) -> Result<(), CloudflareApiError> {
        self.request(
            "PUT",
            &format!("/zones/{}/email/routing/dns", path_segment(zone_id)),
            Some(serde_json::json!({})),
        )
        .await?;
        Ok(())
    }

    /// Lists DNS records in a zone.
    pub async fn list_dns_records(
        &self,
        zone_id: &str,
    ) -> Result<Vec<DnsRecord>, CloudflareApiError> {
        let value = self
            .request(
                "GET",
                &format!("/zones/{}/dns_records?per_page=1000", path_segment(zone_id)),
                None,
            )
            .await?;
        decode_result(value)
    }

    /// Creates a DNS record.
    pub async fn create_dns_record(
        &self,
        zone_id: &str,
        record: &DnsRecord,
    ) -> Result<DnsRecord, CloudflareApiError> {
        let value = self
            .request(
                "POST",
                &format!("/zones/{}/dns_records", path_segment(zone_id)),
                Some(record_payload(record)),
            )
            .await?;
        decode_result(value)
    }

    /// Updates a DNS record.
    pub async fn update_dns_record(
        &self,
        zone_id: &str,
        record_id: &str,
        record: &DnsRecord,
    ) -> Result<DnsRecord, CloudflareApiError> {
        let value = self
            .request(
                "PUT",
                &format!(
                    "/zones/{}/dns_records/{}",
                    path_segment(zone_id),
                    path_segment(record_id)
                ),
                Some(record_payload(record)),
            )
            .await?;
        decode_result(value)
    }

    /// Deletes a DNS record.
    pub async fn delete_dns_record(
        &self,
        zone_id: &str,
        record_id: &str,
    ) -> Result<(), CloudflareApiError> {
        self.request(
            "DELETE",
            &format!(
                "/zones/{}/dns_records/{}",
                path_segment(zone_id),
                path_segment(record_id)
            ),
            None,
        )
        .await?;
        Ok(())
    }

    /// Lists Email Routing rules, including the catch-all rule if returned by Cloudflare.
    pub async fn list_email_routing_rules(
        &self,
        zone_id: &str,
    ) -> Result<Vec<EmailRoutingRule>, CloudflareApiError> {
        let value = self
            .request(
                "GET",
                &format!("/zones/{}/email/routing/rules", path_segment(zone_id)),
                None,
            )
            .await?;
        decode_result(value)
    }

    /// Creates a literal recipient rule that routes mail to a Worker.
    pub async fn create_worker_rule(
        &self,
        zone_id: &str,
        recipient: &str,
        worker: &str,
    ) -> Result<EmailRoutingRule, CloudflareApiError> {
        let value = self
            .request(
                "POST",
                &format!("/zones/{}/email/routing/rules", path_segment(zone_id)),
                Some(serde_json::json!({
                    "name": format!("WASI Mailer {recipient}"),
                    "enabled": true,
                    "matchers": [{"type":"literal","field":"to","value":recipient}],
                    "actions": [{"type":"worker","value":worker}]
                })),
            )
            .await?;
        decode_result(value)
    }

    /// Deletes an Email Routing rule.
    pub async fn delete_email_routing_rule(
        &self,
        zone_id: &str,
        rule_id: &str,
    ) -> Result<(), CloudflareApiError> {
        self.request(
            "DELETE",
            &format!(
                "/zones/{}/email/routing/rules/{}",
                path_segment(zone_id),
                path_segment(rule_id)
            ),
            None,
        )
        .await?;
        Ok(())
    }

    /// Gets the zone's catch-all Email Routing rule.
    pub async fn catch_all_rule(
        &self,
        zone_id: &str,
    ) -> Result<EmailRoutingRule, CloudflareApiError> {
        let value = self
            .request(
                "GET",
                &format!(
                    "/zones/{}/email/routing/rules/catch_all",
                    path_segment(zone_id)
                ),
                None,
            )
            .await?;
        decode_result(value)
    }

    /// Replaces the zone's catch-all Email Routing action.
    pub async fn set_catch_all_worker(
        &self,
        zone_id: &str,
        worker: &str,
        enabled: bool,
    ) -> Result<EmailRoutingRule, CloudflareApiError> {
        let value = self
            .request(
                "PUT",
                &format!(
                    "/zones/{}/email/routing/rules/catch_all",
                    path_segment(zone_id)
                ),
                Some(serde_json::json!({
                    "enabled":enabled,
                    "actions":[{"type":"worker","value":worker}]
                })),
            )
            .await?;
        decode_result(value)
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, CloudflareApiError> {
        let body = body
            .map(|value| serde_json::to_vec(&value))
            .transpose()
            .map_err(|_| CloudflareApiError::Decode)?
            .unwrap_or_default();
        let response = self
            .http
            .send(HttpRequest {
                method: method.to_owned(),
                url: format!("{}{path}", self.endpoint),
                headers: vec![
                    ("authorization".to_owned(), format!("Bearer {}", self.token)),
                    ("accept".to_owned(), "application/json".to_owned()),
                    ("content-type".to_owned(), "application/json".to_owned()),
                ],
                body: Bytes::from(body),
            })
            .await
            .map_err(|_| CloudflareApiError::Transport)?;
        self.parse_response(response)
    }

    fn parse_response(
        &self,
        response: HttpResponse,
    ) -> Result<serde_json::Value, CloudflareApiError> {
        match response.status {
            401 => return Err(CloudflareApiError::Unauthorized),
            403 => return Err(CloudflareApiError::Forbidden),
            404 => return Err(CloudflareApiError::NotFound),
            429 => return Err(CloudflareApiError::RateLimited),
            status if !(200..300).contains(&status) => {
                return Err(CloudflareApiError::Api {
                    status,
                    code: None,
                    message: "request failed".to_owned(),
                });
            }
            _ => {}
        }
        let value: serde_json::Value =
            serde_json::from_slice(&response.body).map_err(|_| CloudflareApiError::Decode)?;
        if value.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            let code = value
                .get("errors")
                .and_then(serde_json::Value::as_array)
                .and_then(|errors| errors.first())
                .and_then(|error| error.get("code"))
                .and_then(serde_json::Value::as_u64);
            let message = value
                .get("errors")
                .and_then(serde_json::Value::as_array)
                .map(|errors| {
                    errors
                        .iter()
                        .filter_map(|error| {
                            error.get("message").and_then(serde_json::Value::as_str)
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| "request failed".to_owned())
                .replace(&self.token, "[REDACTED]");
            return Err(CloudflareApiError::Api {
                status: response.status,
                code,
                message,
            });
        }
        Ok(value)
    }
}

fn decode_result<T: for<'de> Deserialize<'de>>(
    value: serde_json::Value,
) -> Result<T, CloudflareApiError> {
    serde_json::from_value(
        value
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )
    .map_err(|_| CloudflareApiError::Decode)
}

fn record_payload(record: &DnsRecord) -> serde_json::Value {
    serde_json::json!({
        "type":record.record_type,
        "name":record.name,
        "content":record.content,
        "ttl":record.ttl,
        "proxied":record.proxied,
        "priority":record.priority
    })
}

fn path_segment(segment: &str) -> String {
    segment
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn query_component(value: &str) -> String {
    path_segment(value).replace("%20", "+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasi_forge::http_client::{HttpResponse, MemoryHttpClient};

    fn response(value: serde_json::Value) -> HttpResponse {
        HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from(value.to_string()),
        }
    }

    #[expect(clippy::expect_used, reason = "test client setup")]
    fn client(http: Arc<MemoryHttpClient>) -> CloudflareApi {
        CloudflareApi::with_endpoint(http, "token-test-never-real", "https://cf.test/api")
            .expect("test Cloudflare client")
    }

    #[tokio::test]
    #[expect(clippy::expect_used, reason = "mocked API test setup")]
    async fn zone_lookup_and_routing_enable_use_mocked_http() {
        let http = Arc::new(MemoryHttpClient::new());
        http.push_response(response(serde_json::json!({
            "success":true,
            "result":[{"id":"zone_1","name":"example.test","status":"active"}]
        })))
        .expect("mock zone response");
        http.push_response(response(serde_json::json!({
            "success":true,
            "result":{"enabled":true,"status":"enabled"}
        })))
        .expect("mock status response");
        let api = client(Arc::clone(&http));
        let zone = api.zone_by_name("example.test").await;
        assert_eq!(
            zone,
            Ok(Some(Zone {
                id: "zone_1".to_owned(),
                name: "example.test".to_owned(),
                status: "active".to_owned(),
            }))
        );
        let status = api.email_routing_status("zone_1").await;
        assert_eq!(
            status,
            Ok(EmailRoutingStatus {
                enabled: true,
                status: "enabled".to_owned(),
            })
        );
        let requests = http.recorded_requests().unwrap_or_default();
        assert_eq!(
            requests[0].url,
            "https://cf.test/api/zones?name=example.test&per_page=1"
        );
        assert_eq!(requests[1].method, "GET");
        assert!(
            requests.iter().all(|request| request
                .headers
                .iter()
                .any(|(name, value)| name == "authorization"
                    && value == "Bearer token-test-never-real"))
        );
        assert!(!format!("{api:?}").contains("token-test-never-real"));
    }

    #[tokio::test]
    #[expect(clippy::expect_used, reason = "mocked API test setup")]
    async fn dns_and_rule_mutations_use_expected_endpoints() {
        let http = Arc::new(MemoryHttpClient::new());
        for value in [
            serde_json::json!({"success":true,"result":[]}),
            serde_json::json!({"success":true,"result":{"id":"dns_1","type":"TXT","name":"example.test","content":"v=spf1","ttl":1,"proxied":false}}),
            serde_json::json!({"success":true,"result":{"id":"dns_1","type":"TXT","name":"example.test","content":"v=spf2","ttl":1,"proxied":false}}),
            serde_json::json!({"success":true,"result":{"id":"dns_1"}}),
            serde_json::json!({"success":true,"result":[]}),
            serde_json::json!({"success":true,"result":{"id":"rule_1","name":"Mail user@example.test","enabled":true,"matchers":[{"type":"literal","field":"to","value":"user@example.test"}],"actions":[{"type":"worker","value":"wasi-mailer"}]}}),
            serde_json::json!({"success":true,"result":{"id":"rule_1"}}),
        ] {
            http.push_response(response(value))
                .expect("mock API response");
        }
        let api = client(Arc::clone(&http));
        let record = DnsRecord {
            id: String::new(),
            record_type: "TXT".to_owned(),
            name: "example.test".to_owned(),
            content: "v=spf1".to_owned(),
            ttl: 1,
            proxied: false,
            priority: None,
        };
        assert!(api.list_dns_records("zone_1").await.is_ok());
        assert!(api.create_dns_record("zone_1", &record).await.is_ok());
        assert!(
            api.update_dns_record(
                "zone_1",
                "dns_1",
                &DnsRecord {
                    content: "v=spf2".to_owned(),
                    ..record
                }
            )
            .await
            .is_ok()
        );
        assert!(api.delete_dns_record("zone_1", "dns_1").await.is_ok());
        assert!(api.list_email_routing_rules("zone_1").await.is_ok());
        assert!(
            api.create_worker_rule("zone_1", "user@example.test", "wasi-mailer")
                .await
                .is_ok()
        );
        assert!(
            api.delete_email_routing_rule("zone_1", "rule_1")
                .await
                .is_ok()
        );
        let requests = http.recorded_requests().unwrap_or_default();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[2].method, "PUT");
        assert_eq!(requests[3].method, "DELETE");
        let create_rule: serde_json::Value =
            serde_json::from_slice(&requests[5].body).unwrap_or_default();
        assert_eq!(create_rule["matchers"][0]["value"], "user@example.test");
        assert_eq!(create_rule["actions"][0]["type"], "worker");
    }

    #[tokio::test]
    #[expect(clippy::expect_used, reason = "mocked API test setup")]
    async fn maps_permission_and_api_errors_without_leaking_token() {
        let http = Arc::new(MemoryHttpClient::new());
        http.push_response(HttpResponse {
            status: 403,
            headers: Vec::new(),
            body: Bytes::from_static(b"{}"),
        })
        .expect("mock permission failure");
        http.push_response(response(serde_json::json!({
            "success":false,
            "errors":[{"code":1003,"message":"invalid token token-test-never-real"}],
            "result":null
        })))
        .expect("mock API error");
        let api = client(Arc::clone(&http));
        assert_eq!(
            api.zone_by_name("example.test").await,
            Err(CloudflareApiError::Forbidden)
        );
        assert_eq!(
            api.email_routing_status("zone_1").await,
            Err(CloudflareApiError::Api {
                status: 200,
                code: Some(1003),
                message: "invalid token [REDACTED]".to_owned(),
            })
        );
        assert!(matches!(
            CloudflareApi::with_endpoint(
                Arc::clone(&http) as Arc<dyn HttpClient>,
                "  ",
                "https://cf.test"
            ),
            Err(CloudflareApiError::MissingToken)
        ));
    }
}
