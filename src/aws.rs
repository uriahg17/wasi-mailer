//! AWS request validation and SESv2 transport.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::{BigUint, RsaPublicKey};
use serde::Deserialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest};
use wasi_forge::mail::{MailTransport, OutboundEmail, SendReceipt};

use crate::aws_sigv4::{Credentials, sign_request};

#[derive(Deserialize)]
pub(crate) struct AwsCredentials {
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
    pub(crate) region: String,
    #[serde(default)]
    pub(crate) session_token: Option<String>,
    #[serde(default)]
    pub(crate) inbound_bucket: Option<String>,
}

impl AwsCredentials {
    pub(crate) fn from_value(value: &serde_json::Value) -> Result<Self> {
        let credentials: Self = serde_json::from_value(value.clone())
            .map_err(|_| ForgeError::BadRequest("invalid SES credentials".to_owned()))?;
        if credentials.access_key_id.trim().is_empty()
            || credentials.secret_access_key.trim().is_empty()
            || credentials.region.trim().is_empty()
        {
            return Err(ForgeError::BadRequest(
                "SES access key, secret key, and region are required".to_owned(),
            ));
        }
        if !credentials
            .region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(ForgeError::BadRequest("invalid AWS region".to_owned()));
        }
        Ok(credentials)
    }

    fn signing_credentials(&self) -> Credentials<'_> {
        Credentials {
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            session_token: self.session_token.as_deref(),
        }
    }
}

pub(crate) fn validate_sns_url(url: &str, region: &str) -> Result<()> {
    let uri: http::Uri = url
        .parse()
        .map_err(|_| ForgeError::Unauthorized("invalid SNS URL".to_owned()))?;
    let expected_host = format!("sns.{region}.amazonaws.com");
    if uri.scheme_str() != Some("https")
        || uri.authority().is_none_or(|authority| {
            authority.host() != expected_host || authority.port_u16().is_some()
        })
    {
        return Err(ForgeError::Unauthorized(
            "SNS URL must use the configured regional HTTPS endpoint".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_sns_certificate_url(url: &str, region: &str) -> Result<()> {
    validate_sns_url(url, region)?;
    let uri: http::Uri = url
        .parse()
        .map_err(|_| ForgeError::Unauthorized("invalid SNS certificate URL".to_owned()))?;
    if !uri.path().starts_with("/SimpleNotificationService-")
        || !uri.path().ends_with(".pem")
        || uri.query().is_some()
    {
        return Err(ForgeError::Unauthorized(
            "invalid SNS certificate path".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn s3_object_url(bucket: &str, object_key: &str, region: &str) -> Result<String> {
    if bucket.is_empty()
        || !bucket.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
    {
        return Err(ForgeError::BadRequest(
            "invalid SES S3 bucket name".to_owned(),
        ));
    }
    let key = decode_form_component(object_key)?;
    let mut path = String::new();
    for byte in key {
        if byte == b'/' || byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
        {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(format!("https://s3.{region}.amazonaws.com/{bucket}/{path}"))
}

fn decode_form_component(value: &str) -> Result<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = bytes
                    .get(index + 1)
                    .and_then(|byte| hex_nibble(*byte))
                    .ok_or_else(|| {
                        ForgeError::BadRequest("invalid SES S3 object key".to_owned())
                    })?;
                let low = bytes
                    .get(index + 2)
                    .and_then(|byte| hex_nibble(*byte))
                    .ok_or_else(|| {
                        ForgeError::BadRequest("invalid SES S3 object key".to_owned())
                    })?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    Ok(decoded)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn sns_region(url: &str) -> Result<String> {
    let uri: http::Uri = url
        .parse()
        .map_err(|_| ForgeError::Unauthorized("invalid SNS certificate URL".to_owned()))?;
    let host = uri
        .authority()
        .map(http::uri::Authority::host)
        .ok_or_else(|| ForgeError::Unauthorized("SNS certificate URL has no host".to_owned()))?;
    let region = host
        .strip_prefix("sns.")
        .and_then(|host| host.strip_suffix(".amazonaws.com"))
        .filter(|region| {
            !region.is_empty()
                && region
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        .ok_or_else(|| ForgeError::Unauthorized("invalid SNS certificate host".to_owned()))?;
    Ok(region.to_owned())
}

pub(crate) fn sns_canonical_string(message: &serde_json::Value) -> Result<Vec<u8>> {
    let message_type = required_sns_field(message, "Type")?;
    let keys = match message_type {
        "Notification" => [
            "Message",
            "MessageId",
            "Subject",
            "Timestamp",
            "TopicArn",
            "Type",
            "UnsubscribeURL",
        ]
        .as_slice(),
        "SubscriptionConfirmation" | "UnsubscribeConfirmation" => [
            "Message",
            "MessageId",
            "SubscribeURL",
            "Timestamp",
            "Token",
            "TopicArn",
            "Type",
        ]
        .as_slice(),
        _ => {
            return Err(ForgeError::BadRequest(
                "unsupported SNS message type".to_owned(),
            ));
        }
    };
    let mut canonical = Vec::new();
    for key in keys {
        if let Some(value) = message.get(key).and_then(serde_json::Value::as_str) {
            canonical.extend_from_slice(key.as_bytes());
            canonical.push(b'\n');
            canonical.extend_from_slice(value.as_bytes());
            canonical.push(b'\n');
        } else if *key == "Message" || *key == "MessageId" || *key == "Type" {
            return Err(ForgeError::BadRequest(format!(
                "SNS message is missing {key}"
            )));
        }
    }
    Ok(canonical)
}

pub(crate) fn verify_sns_signature(
    message: &serde_json::Value,
    certificate_pem: &[u8],
) -> Result<()> {
    let version = required_sns_field(message, "SignatureVersion")?;
    let signature = required_sns_field(message, "Signature")?;
    let signature = STANDARD
        .decode(signature)
        .map_err(|_| ForgeError::Unauthorized("invalid SNS signature encoding".to_owned()))?;
    let (_, pem) = x509_parser::pem::parse_x509_pem(certificate_pem)
        .map_err(|_| ForgeError::Unauthorized("invalid SNS signing certificate".to_owned()))?;
    if pem.label != "CERTIFICATE" {
        return Err(ForgeError::Unauthorized(
            "invalid SNS signing certificate".to_owned(),
        ));
    }
    let (_, certificate) = x509_parser::parse_x509_certificate(&pem.contents)
        .map_err(|_| ForgeError::Unauthorized("invalid SNS signing certificate".to_owned()))?;
    let public_key = match certificate
        .public_key()
        .parsed()
        .map_err(|_| ForgeError::Unauthorized("invalid SNS signing certificate".to_owned()))?
    {
        x509_parser::public_key::PublicKey::RSA(public_key) => public_key,
        _ => {
            return Err(ForgeError::Unauthorized(
                "SNS signing certificate is not RSA".to_owned(),
            ));
        }
    };
    let rsa_key = RsaPublicKey::new(
        BigUint::from_bytes_be(public_key.modulus),
        BigUint::from_bytes_be(public_key.exponent),
    )
    .map_err(|_| ForgeError::Unauthorized("invalid SNS RSA public key".to_owned()))?;
    let canonical = sns_canonical_string(message)?;
    let signature_scheme = match version {
        "1" => Pkcs1v15Sign::new::<Sha1>(),
        "2" => Pkcs1v15Sign::new::<Sha256>(),
        _ => {
            return Err(ForgeError::Unauthorized(
                "unsupported SNS signature version".to_owned(),
            ));
        }
    };
    let digest = if version == "1" {
        Sha1::digest(&canonical).to_vec()
    } else {
        Sha256::digest(&canonical).to_vec()
    };
    rsa_key
        .verify(signature_scheme, &digest, &signature)
        .map_err(|_| ForgeError::Unauthorized("invalid SNS signature".to_owned()))
}

fn required_sns_field<'a>(message: &'a serde_json::Value, field: &str) -> Result<&'a str> {
    message
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::BadRequest(format!("SNS message is missing {field}")))
}

pub(crate) async fn validate_credentials(
    http: &dyn HttpClient,
    credentials: &AwsCredentials,
    now_unix: i64,
) -> Result<()> {
    let body = b"Action=GetCallerIdentity&Version=2011-06-15";
    let url = format!("https://sts.{}.amazonaws.com/", credentials.region);
    let request = signed_request(
        "POST",
        &url,
        "application/x-www-form-urlencoded",
        body,
        "sts",
        credentials,
        now_unix,
    )?;
    let response = http.send(request).await?;
    if !(200..300).contains(&response.status)
        || !String::from_utf8_lossy(&response.body).contains("<Arn>")
    {
        return Err(ForgeError::BadRequest(
            "AWS STS credential validation failed".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn signed_request(
    method: &str,
    url: &str,
    content_type: &str,
    body: &[u8],
    service: &str,
    credentials: &AwsCredentials,
    now_unix: i64,
) -> Result<HttpRequest> {
    signed_request_with_headers(
        method,
        url,
        &[("content-type".to_owned(), content_type.to_owned())],
        body,
        service,
        credentials,
        now_unix,
    )
}

pub(crate) fn signed_request_with_headers(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    service: &str,
    credentials: &AwsCredentials,
    now_unix: i64,
) -> Result<HttpRequest> {
    let timestamp = timestamp_from_unix(now_unix)?;
    let signed = sign_request(
        method,
        url,
        headers,
        body,
        &credentials.region,
        service,
        credentials.signing_credentials(),
        &timestamp,
    )?;
    let mut request_headers = headers.to_vec();
    request_headers.push(("x-amz-date".to_owned(), timestamp));
    if let Some(token) = credentials.session_token.as_deref() {
        request_headers.push(("x-amz-security-token".to_owned(), token.to_owned()));
    }
    request_headers.push(("authorization".to_owned(), signed.authorization));
    Ok(HttpRequest {
        method: method.to_owned(),
        url: url.to_owned(),
        headers: request_headers,
        body: Bytes::copy_from_slice(body),
    })
}

pub(crate) fn timestamp_from_unix(unix_seconds: i64) -> Result<String> {
    if unix_seconds < 0 {
        return Err(ForgeError::Internal(
            "AWS signing clock is before the Unix epoch".to_owned(),
        ));
    }
    let days = unix_seconds / 86_400;
    let seconds = unix_seconds % 86_400;
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let second = seconds % 60;
    Ok(format!(
        "{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z"
    ))
}

/// SESv2 raw-message transport using AWS Signature Version 4.
pub struct SesMailTransport {
    http: std::sync::Arc<dyn HttpClient>,
    credentials: AwsCredentials,
}

impl SesMailTransport {
    /// Creates a SES transport backed by a runtime-neutral HTTP client.
    pub(crate) fn new(http: std::sync::Arc<dyn HttpClient>, credentials: AwsCredentials) -> Self {
        Self { http, credentials }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransport for SesMailTransport {
    async fn send(&self, email: OutboundEmail) -> Result<SendReceipt> {
        if email.envelope_to.is_empty() {
            return Err(ForgeError::BadRequest(
                "outbound email must have at least one recipient".to_owned(),
            ));
        }
        let payload = serde_json::json!({
            "FromEmailAddress": email.envelope_from,
            "Destination": { "ToAddresses": email.envelope_to },
            "Content": { "Raw": { "Data": STANDARD.encode(&email.raw_mime) } },
        });
        let body = serde_json::to_vec(&payload)
            .map_err(|error| ForgeError::Internal(format!("serialize SES request: {error}")))?;
        let url = format!(
            "https://email.{}.amazonaws.com/v2/email/outbound-emails",
            self.credentials.region
        );
        let request = signed_request(
            "POST",
            &url,
            "application/json",
            &body,
            "ses",
            &self.credentials,
            current_unix()?,
        )?;
        let response = self.http.send(request).await?;
        if !(200..300).contains(&response.status) {
            return Err(ForgeError::Internal(format!(
                "SES send failed with HTTP {}",
                response.status
            )));
        }
        let parsed: serde_json::Value = serde_json::from_slice(&response.body)
            .map_err(|_| ForgeError::Internal("invalid SES response".to_owned()))?;
        let provider_message_id = parsed
            .get("MessageId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ForgeError::Internal("SES response omitted MessageId".to_owned()))?;
        Ok(SendReceipt {
            provider_message_id: provider_message_id.to_owned(),
        })
    }
}

pub(crate) fn current_unix() -> Result<i64> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ForgeError::Internal("system clock before Unix epoch".to_owned()))?
            .as_secs(),
    )
    .map_err(|_| ForgeError::Internal("system clock out of range".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{validate_sns_certificate_url, verify_sns_signature};

    const MESSAGE: &str = "hello world";
    const CERTIFICATE: &[u8] = include_bytes!("../tests/sns_test_cert.pem");
    const SIGNATURE_V1: &str = "d0P+7HtPAa9SEOTsrncmV6G7RAoyDzw1C83MhjBnt3An+Pi2Y8hlinjHSShgGbTzaVKxpvjGe+zESp6KFla629LUXyn6D51mjvfAcuvztJQ5bU+K9oVuL0LrZSDD1pXHyJ2sj/2M4a4no19IY3HiQH5s9xy5aSn7LPy4Eqvq0uMfI2UzE1xYedkc7KHyawPIA/V4V7ZxnmAF7aOBIImhO3LDd3jSfvLFpevCJL2tYRNtUrc+bEAQ4LXaV5ORV5M5tpgWYdwXTiOgaTrDCJ91nTuCuzHJpTMgcN3sQt19XyK2xQUBLXap2NWCqvAKZ7otXZLstjfW4sJGfUot46+P9g==";
    const SIGNATURE_V2: &str = "gGcue/c6X2yY6DYa66A6YIg8N3ew0n1Fdq9tYm5p0PCcPGedsO0dGZVAEwCDyBwO94rXYn6Z/a0TBcJjxfFGmj6ubSRMmDNgmVqCMngctHf6KwsGZHI9zwbrR18Cbz+nvALkZ+dDe8dtlddqG+8mT7p0hs+OCLurzjVcSiovSxRX0M0bqBoDKbnJoXskNthnwBjhoYuwIHgLHVe0nAWSbwGKvA5IE0PIIID3mwqYgTzEXhhtHQB3ArFGX1i3gPaVQ8NrO6rqAOIGQTqd1kaDVwR1xh9sga/5HwldbMneP8dijiSm7dh2C3sz9MYEaiSHZthWi6ealZ9xO3dUbktauQ==";

    #[test]
    #[expect(clippy::expect_used, reason = "fixed test signatures should be valid")]
    fn sns_accepts_published_signature_versions_and_rejects_tampering() {
        for (version, signature) in [("1", SIGNATURE_V1), ("2", SIGNATURE_V2)] {
            let notification = serde_json::json!({
                "Type": "Notification",
                "Message": MESSAGE,
                "MessageId": "sns-msg-1",
                "Timestamp": "2025-01-01T00:00:00.000Z",
                "TopicArn": "arn:aws:sns:us-east-1:123456789012:test",
                "SignatureVersion": version,
                "Signature": signature
            });
            verify_sns_signature(&notification, CERTIFICATE).expect("valid SNS signature");
            let mut invalid = notification;
            invalid["Signature"] = serde_json::Value::String("AAAA".to_owned());
            assert!(verify_sns_signature(&invalid, CERTIFICATE).is_err());
        }
    }

    #[test]
    fn sns_certificate_urls_reject_untrusted_hosts_and_paths() {
        assert!(
            validate_sns_certificate_url(
                "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-test.pem",
                "us-east-1"
            )
            .is_ok()
        );
        assert!(validate_sns_certificate_url(
            "https://sns.us-east-1.amazonaws.com.attacker.test/SimpleNotificationService-test.pem",
            "us-east-1"
        )
        .is_err());
        assert!(
            validate_sns_certificate_url(
                "http://sns.us-east-1.amazonaws.com/SimpleNotificationService-test.pem",
                "us-east-1"
            )
            .is_err()
        );
    }
}
