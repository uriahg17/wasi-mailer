//! Signed generic inbound relay tests.

#![allow(missing_docs)]

use hmac::{Hmac, Mac};
use http::{Method, StatusCode};
use sha2::Sha256;
use wasi_mailer::providers::verify_relay_signature;

#[path = "support/phase5.rs"]
mod support;

type HmacSha256 = Hmac<Sha256>;

fn relay_signature(secret: &[u8], timestamp: &str, body: &[u8]) -> String {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need clear diagnostics"
)]
async fn signed_relay_accepts_valid_mime_and_rejects_tampered_or_expired_requests() {
    let harness = support::setup().await;
    let body = bytes::Bytes::from_static(
        b"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: relay\r\n\r\nhello",
    );
    let timestamp = "1764690000";
    let signature = relay_signature(&harness.relay_secret, timestamp, &body);
    let accepted = harness
        .app
        .request(
            Method::POST,
            "/api/inbound",
            &[
                ("x-wasi-mailer-signature", &signature),
                ("x-wasi-mailer-timestamp", timestamp),
            ],
            body.clone(),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert_eq!(harness.queue.pending_len().expect("queue length"), 1);

    let tampered = harness
        .app
        .request(
            Method::POST,
            "/api/inbound",
            &[
                ("x-wasi-mailer-signature", "sha256=00"),
                ("x-wasi-mailer-timestamp", timestamp),
            ],
            body.clone(),
        )
        .await;
    assert_eq!(tampered.status(), StatusCode::UNAUTHORIZED);

    let expired_timestamp = "1764689699";
    let expired_signature = relay_signature(&harness.relay_secret, expired_timestamp, &body);
    let expired = harness
        .app
        .request(
            Method::POST,
            "/api/inbound",
            &[
                ("x-wasi-mailer-signature", &expired_signature),
                ("x-wasi-mailer-timestamp", expired_timestamp),
            ],
            body,
        )
        .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        harness
            .queue
            .pending_len()
            .expect("rejected requests are not queued"),
        1
    );
    assert!(
        verify_relay_signature(
            &harness.relay_secret,
            timestamp,
            &signature,
            b"different body",
            1_764_690_000
        )
        .is_err()
    );
}
