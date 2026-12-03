#![allow(missing_docs)]

use bytes::Bytes;
use http::StatusCode;
use wasi_forge::db::Database;
use wasi_forge::http_client::HttpResponse;
use wasi_forge::mail::OutboundEmail;
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

fn success_response(body: &'static [u8]) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Bytes::from_static(body),
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "mocked Cloudflare requests need diagnostics"
)]
async fn cloudflare_api_token_is_validated_and_resolver_sends_raw_mime() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    harness
        .http
        .push_response(success_response(
            br#"{"success":true,"result":{"status":"active"}}"#,
        ))
        .expect("mock token verification");
    let configured = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider": "cloudflare",
                "receiving_provider": "none",
                "credentials": {
                    "cloudflare": {
                        "account_id": "account-123",
                        "api_token": "cf-secret-token"
                    }
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    let response = String::from_utf8_lossy(configured.body());
    assert!(!response.contains("cf-secret-token"));
    assert!(response.contains("••••oken"));
    let encrypted = harness
        .db
        .query_one(
            "SELECT state_box FROM domain_provider_state WHERE domain_id = 'dom_demo' AND provider = 'cloudflare'",
            &[],
        )
        .await
        .expect("Cloudflare state query")
        .expect("Cloudflare state saved");
    assert!(
        !encrypted
            .text("state_box")
            .expect("encrypted state")
            .contains("cf-secret-token")
    );

    harness
        .http
        .push_response(success_response(
            br#"{"success":true,"result":{"message_id":"cf-message-1"}}"#,
        ))
        .expect("mock Cloudflare send");
    let raw_mime = Bytes::from_static(
        b"From: alice@example.test\r\nTo: bob@outside.test\r\nSubject: Test\r\n\r\nhello",
    );
    let sent = harness
        .resolver
        .send_for_domain(
            "example.test",
            OutboundEmail {
                envelope_from: "alice@example.test".to_owned(),
                envelope_to: vec!["bob@outside.test".to_owned()],
                message_id: "<cf-test@example.test>".to_owned(),
                raw_mime: raw_mime.clone(),
            },
        )
        .await
        .expect("Cloudflare send");
    assert_eq!(sent.provider_message_id, "cf-message-1");
    let requests = harness
        .http
        .recorded_requests()
        .expect("Cloudflare HTTP requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].url,
        "https://api.cloudflare.com/client/v4/user/tokens/verify"
    );
    assert_eq!(
        requests[1].url,
        "https://api.cloudflare.com/client/v4/accounts/account-123/email/sending/send_raw"
    );
    assert!(
        requests[1]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer cf-secret-token")
    );
    let payload: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("Cloudflare request payload");
    assert_eq!(payload["from"], "alice@example.test");
    assert_eq!(payload["recipients"][0], "bob@outside.test");
    assert_eq!(
        payload["mime_message"],
        String::from_utf8_lossy(&raw_mime).as_ref()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "mocked Cloudflare requests need diagnostics"
)]
async fn cloudflare_rejects_invalid_api_token_without_saving_credentials() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    harness
        .http
        .push_response(HttpResponse {
            status: 403,
            headers: Vec::new(),
            body: Bytes::from_static(
                br#"{"success":false,"errors":[{"message":"invalid token"}]}"#,
            ),
        })
        .expect("mock invalid token response");
    let configured = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider": "cloudflare",
                "receiving_provider": "none",
                "credentials": {
                    "cloudflare": {
                        "account_id": "account-123",
                        "api_token": "invalid-token"
                    }
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured.status(), StatusCode::BAD_REQUEST);
    assert!(
        harness
            .db
            .query_one(
                "SELECT domain_id FROM domain_provider_state WHERE domain_id = 'dom_demo' AND provider = 'cloudflare'",
                &[],
            )
            .await
            .expect("Cloudflare state query")
            .is_none()
    );
}
