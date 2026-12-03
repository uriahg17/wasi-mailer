//! Resend inbound webhook signature and mocked fetch coverage.

#![allow(missing_docs)]

use base64::Engine;
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{Method, StatusCode};
use sha2::Sha256;
use wasi_forge::http_client::HttpResponse;
use wasi_mailer::providers::verify_svix_signature;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

type HmacSha256 = Hmac<Sha256>;

fn svix_signature(secret: &str, id: &str, timestamp: &str, body: &[u8]) -> String {
    let encoded = secret.strip_prefix("whsec_").unwrap_or(secret);
    let key = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(encoded)
        .unwrap_or_default();
    let Ok(mut mac) = HmacSha256::new_from_slice(&key) else {
        return String::new();
    };
    mac.update(id.as_bytes());
    mac.update(b".");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    format!(
        "v1,{}",
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    )
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need clear diagnostics"
)]
async fn resend_inbound_verifies_svix_before_mock_fetch_and_enqueues_raw_email() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    let webhook_secret = "whsec_ZmFrZS1yZXNlbmQta2V5";
    let configured = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider":"resend",
                "receiving_provider":"resend",
                "credentials":{
                    "api_key":"resend-api-key-secret",
                    "webhook_secret":webhook_secret
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);

    let now = "1764690000";
    let message_id = "msg-svix-1";
    let body = Bytes::from_static(
        br#"{"type":"email.received","data":{"email_id":"email_123","from":"sender@outside.test","to":["alice@example.test"]}}"#,
    );
    let signature = svix_signature(webhook_secret, message_id, now, &body);
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(
                br#"{"raw":"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: inbound\r\n\r\nhello","from":"sender@outside.test","to":["alice@example.test"]}"#,
            ),
        })
        .expect("mock Resend inbound response");
    let accepted = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/resend",
            &[
                ("svix-id", message_id),
                ("svix-timestamp", now),
                ("svix-signature", &signature),
            ],
            body.clone(),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert_eq!(harness.queue.pending_len().expect("queue length"), 1);
    assert_eq!(
        harness
            .http
            .recorded_requests()
            .expect("fetch request count")
            .len(),
        1
    );

    let tampered = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/resend",
            &[
                ("svix-id", message_id),
                ("svix-timestamp", now),
                ("svix-signature", "v1,AAAA"),
            ],
            body.clone(),
        )
        .await;
    assert_eq!(tampered.status(), StatusCode::UNAUTHORIZED);
    let expired_timestamp = "1764689699";
    let expired_signature = svix_signature(webhook_secret, message_id, expired_timestamp, &body);
    let expired = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/resend",
            &[
                ("svix-id", message_id),
                ("svix-timestamp", expired_timestamp),
                ("svix-signature", &expired_signature),
            ],
            body,
        )
        .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        harness
            .http
            .recorded_requests()
            .expect("no extra fetch")
            .len(),
        1
    );

    assert!(
        verify_svix_signature(
            webhook_secret,
            message_id,
            now,
            &signature,
            b"{}",
            1_764_690_000
        )
        .is_err()
    );
}
