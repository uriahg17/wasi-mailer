//! Phase 5 provider configuration and transport resolution tests.

#![allow(missing_docs)]

use bytes::Bytes;
use http::StatusCode;
use wasi_forge::db::Database;
use wasi_forge::http_client::HttpResponse;
use wasi_forge::mail::OutboundEmail;
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

#[tokio::test]
#[expect(clippy::expect_used, reason = "test assertions need clear diagnostics")]
async fn provider_config_is_encrypted_masked_audited_and_used_by_resolver() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let member = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    let input = serde_json::json!({
        "sending_provider": "resend",
        "receiving_provider": "resend",
        "credentials": {
            "api_key": "resend-api-key-secret",
            "webhook_secret": "whsec_ZmFrZS1yZXNlbmQta2V5"
        }
    });
    let updated = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &input,
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_body = String::from_utf8_lossy(updated.body());
    assert!(!updated_body.contains("resend-api-key-secret"));
    assert!(!updated_body.contains("whsec_ZmFrZS1yZXNlbmQta2V5"));
    let updated_json: serde_json::Value =
        serde_json::from_slice(updated.body()).expect("masked provider response");
    assert_eq!(updated_json["credentials"]["resend"]["api_key"], "••••cret");
    assert_eq!(
        updated_json["credentials"]["resend"]["webhook_secret"],
        "••••a2V5"
    );

    let fetched = harness
        .app
        .get(
            "/api/admin/domains/dom_demo/providers",
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(fetched.status(), StatusCode::OK);
    assert!(!String::from_utf8_lossy(fetched.body()).contains("resend-api-key-secret"));
    assert_eq!(
        harness
            .app
            .get(
                "/api/admin/domains/dom_demo/providers",
                &[("cookie", &member)]
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let saved = harness
        .db
        .query_one(
            "SELECT state_box FROM domain_provider_state WHERE domain_id = 'dom_demo' AND provider = 'resend'",
            &[],
        )
        .await
        .expect("provider state query")
        .expect("provider state row");
    let encrypted = saved.text("state_box").expect("encrypted state");
    assert!(!encrypted.contains("resend-api-key-secret"));
    let decrypted =
        wasi_mailer::secret_box::decrypt(&harness.secret_key, &encrypted).expect("decrypt");
    assert!(decrypted.contains("resend-api-key-secret"));
    let audit = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action = 'admin.domain.providers.update'",
            &[],
        )
        .await
        .expect("audit query")
        .expect("audit count");
    assert_eq!(audit.i64("count").expect("audit count value"), 1);

    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(br#"{"id":"resend-message-1"}"#),
        })
        .expect("mock provider response");
    let sent = harness
        .resolver
        .send_for_domain(
            "example.test",
            OutboundEmail {
                envelope_from: "alice@example.test".to_owned(),
                envelope_to: vec!["recipient@outside.test".to_owned()],
                message_id: "<provider-test@example.test>".to_owned(),
                raw_mime: Bytes::from_static(
                    b"From: alice@example.test\r\nTo: recipient@outside.test\r\nSubject: test\r\n\r\nhello",
                ),
            },
        )
        .await
        .expect("Resend send");
    assert_eq!(sent.provider_message_id, "resend-message-1");
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].url,
        wasi_mailer::providers::ResendMailTransport::DEFAULT_ENDPOINT
    );
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer resend-api-key-secret")
    );

    harness
        .db
        .execute(
            "UPDATE domains SET sending_provider = 'none' WHERE id = 'dom_demo'",
            &[],
        )
        .await
        .expect("set no provider");
    let no_provider = harness
        .resolver
        .send_for_domain(
            "example.test",
            OutboundEmail {
                envelope_from: "alice@example.test".to_owned(),
                envelope_to: vec!["recipient@outside.test".to_owned()],
                message_id: "<none@example.test>".to_owned(),
                raw_mime: Bytes::new(),
            },
        )
        .await
        .expect_err("none provider must fail clearly");
    assert!(no_provider.to_string().contains("no sending provider"));
    assert!(
        harness
            .fallback
            .sent_messages()
            .expect("memory sends")
            .is_empty()
    );

    harness
        .db
        .execute(
            "UPDATE domains SET sending_provider = 'memory' WHERE id = 'dom_demo'",
            &[],
        )
        .await
        .expect("set memory provider");
    harness
        .resolver
        .send_for_domain(
            "example.test",
            OutboundEmail {
                envelope_from: "alice@example.test".to_owned(),
                envelope_to: vec!["recipient@outside.test".to_owned()],
                message_id: "<memory@example.test>".to_owned(),
                raw_mime: Bytes::new(),
            },
        )
        .await
        .expect("memory send");
    assert_eq!(
        harness
            .fallback
            .sent_messages()
            .expect("memory sends")
            .len(),
        1
    );
}
