//! AWS STS/SES and SNS ingress coverage using mocked provider HTTP.

#![allow(missing_docs)]

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::db::Database;
use wasi_forge::http_client::HttpResponse;
use wasi_forge::mail::OutboundEmail;
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

const SNS_MESSAGE: &str = r#"{"mail":{"source":"sender@outside.test","destination":["alice@example.test"]},"rawMime":"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: SES inbound\r\n\r\nhello"}"#;
const SNS_SIGNATURE_V2: &str = "OFppCkYWowGVkUNdtyf2f0oiiksYfb7ni5o2tKKeNynyP27UxO1ASunFpdWVt1UGeJsDQ6YanOpbnalQDsrmrlMUmlLO/BHypkGnmOcZLDD3x0V0bgtorelxftrDitghPfZN1d2UfqVSZyYpSR2TeOnRQ6/f9ImP5m3nIohwD01E2tWA0y85GZwGUKicdh8uhAFgcpsboUMQ2w19AGKELagp1cIuQ7PfkuJ0LzfvuDherEfMdhOak1rMGJmv9z15HNbYW3vrKTQf2nipwX76tXwBIYnwNNnPDRnp+tKGk8FAq6O7FC5XZiUmH4IqT49ZdJsGfXu/z6E+NSgwwiDnMg==";
const SNS_S3_MESSAGE: &str = r#"{"mail":{"source":"sender@outside.test","destination":["alice@example.test"]},"receipt":{"action":{"bucketName":"mailer-inbound","objectKey":"ses/abc.eml"}}}"#;
const SNS_S3_SIGNATURE_V2: &str = "UPY31YAmB5dfLncZ+ILjT+aFe7FxCHngyEoAOAsqrL/Z+fDjs03XNoSbWlGTq4ywdue0n+T0eF8hp2tccoYCJ6mftd60TfjHorRMrLZv3kyUF7ucQ8LvCEB6B71MI3lBifpq8u+Ru0dniHldK4iMVz5YiWRVr/E/dz3nuNmBOqGys1ZGjGu8yFTtbBmjqORHcIoBY3O33I+kYJdOHSRH3XA3IVf4dMRH7vK1SGpkhVZzrPJSF7rvFahoqZMGPSUQgrG6Ffd7wYNRg4J2a5mGv3f6SzwYtAY+mPUAd6FAJzwrVNjznfl48oGbtthvC2SNgXSSAGIhe4oXCUzLUDL9zA==";
const SNS_CERT_URL: &str = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-test.pem";

fn sts_response() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Bytes::from_static(
            b"<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::123456789012:user/test</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
        ),
    }
}

#[expect(
    clippy::expect_used,
    reason = "SNS fixture serialization needs actionable test diagnostics"
)]
fn sns_notification(signature: &str, certificate_url: &str) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&serde_json::json!({
            "Type": "Notification",
            "Message": SNS_MESSAGE,
            "MessageId": "sns-msg-1",
            "Timestamp": "2025-01-01T00:00:00.000Z",
            "TopicArn": "arn:aws:sns:us-east-1:123456789012:test",
            "SignatureVersion": "2",
            "Signature": signature,
            "SigningCertURL": certificate_url
        }))
        .expect("serialize SNS notification"),
    )
}

#[expect(
    clippy::expect_used,
    reason = "mock STS setup failures need actionable test diagnostics"
)]
async fn configure_ses() -> (support::Harness, String) {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    harness
        .http
        .push_response(sts_response())
        .expect("mock STS response");
    let configured = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider": "ses",
                "receiving_provider": "ses",
                "credentials": {
                    "access_key_id": "AKIDEXAMPLE",
                    "secret_access_key": "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
                    "region": "us-east-1",
                    "inbound_bucket": "mailer-inbound"
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    let response_body = String::from_utf8_lossy(configured.body());
    assert!(!response_body.contains("AKIDEXAMPLE"));
    assert!(!response_body.contains("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"));
    (harness, admin)
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need actionable messages"
)]
async fn ses_provider_uses_sts_validation_and_sends_raw_content_through_resolver() {
    let (harness, _) = configure_ses().await;
    let sts_request = harness
        .http
        .recorded_requests()
        .expect("recorded STS request")
        .remove(0);
    assert_eq!(sts_request.url, "https://sts.us-east-1.amazonaws.com/");
    assert_eq!(sts_request.method, "POST");
    assert_eq!(
        sts_request.body,
        Bytes::from_static(b"Action=GetCallerIdentity&Version=2011-06-15")
    );
    assert!(
        sts_request
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value.starts_with("AWS4-HMAC-SHA256"))
    );

    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(br#"{"MessageId":"ses-message-1"}"#),
        })
        .expect("mock SES response");
    let raw_mime =
        Bytes::from_static(b"From: alice@example.test\r\nTo: bob@outside.test\r\n\r\nSES raw");
    let sent = harness
        .resolver
        .send_for_domain(
            "example.test",
            OutboundEmail {
                envelope_from: "alice@example.test".to_owned(),
                envelope_to: vec!["bob@outside.test".to_owned()],
                message_id: "<ses-test@example.test>".to_owned(),
                raw_mime: raw_mime.clone(),
            },
        )
        .await
        .expect("SES send");
    assert_eq!(sent.provider_message_id, "ses-message-1");
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].url,
        "https://email.us-east-1.amazonaws.com/v2/email/outbound-emails"
    );
    let request: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("SES request JSON");
    assert_eq!(request["FromEmailAddress"], "alice@example.test");
    assert_eq!(request["Destination"]["ToAddresses"][0], "bob@outside.test");
    assert_eq!(
        STANDARD
            .decode(
                request["Content"]["Raw"]["Data"]
                    .as_str()
                    .expect("raw SES payload")
            )
            .expect("decode raw MIME"),
        raw_mime
    );
    assert!(
        requests[1]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value.starts_with("AWS4-HMAC-SHA256"))
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need actionable messages"
)]
async fn ses_provider_credentials_are_not_saved_when_sts_validation_fails() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    harness
        .http
        .push_response(HttpResponse {
            status: 403,
            headers: Vec::new(),
            body: Bytes::from_static(b"<Error><Code>SignatureDoesNotMatch</Code></Error>"),
        })
        .expect("mock failed STS response");
    let rejected = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider": "ses",
                "receiving_provider": "none",
                "credentials": {
                    "access_key_id": "AKIDEXAMPLE",
                    "secret_access_key": "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
                    "region": "us-east-1"
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert!(
        harness
            .db
            .query_one(
                "SELECT domain_id FROM domain_provider_state WHERE domain_id = 'dom_demo' AND provider = 'ses'",
                &[],
            )
            .await
            .expect("provider state query")
            .is_none()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need actionable messages"
)]
async fn ses_inbound_verifies_mocked_sns_certificate_and_ingests_inline_mime() {
    let (harness, _) = configure_ses().await;
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(include_bytes!("sns_test_cert.pem")),
        })
        .expect("mock SNS certificate");
    let accepted = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/ses",
            &[],
            sns_notification(SNS_SIGNATURE_V2, SNS_CERT_URL),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert_eq!(harness.queue.pending_len().expect("queued inbound"), 1);
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].url, SNS_CERT_URL);

    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(include_bytes!("sns_test_cert.pem")),
        })
        .expect("mock SNS certificate for invalid signature");
    let rejected = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/ses",
            &[],
            sns_notification("AAAA", SNS_CERT_URL),
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(harness.queue.pending_len().expect("unchanged queue"), 1);

    let before_bad_host = harness
        .http
        .recorded_requests()
        .expect("provider request count")
        .len();
    let bad_host = harness
        .app
        .request(
            Method::POST,
            "/api/inbound/ses",
            &[],
            sns_notification(
                SNS_SIGNATURE_V2,
                "https://sns.us-east-1.amazonaws.com.attacker.test/SimpleNotificationService-test.pem",
            ),
        )
        .await;
    assert_eq!(bad_host.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        harness
            .http
            .recorded_requests()
            .expect("request count after bad host")
            .len(),
        before_bad_host
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need actionable messages"
)]
async fn ses_inbound_fetches_s3_raw_mime_with_a_signed_get() {
    let (harness, _) = configure_ses().await;
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(include_bytes!("sns_test_cert_s3_inbound.pem")),
        })
        .expect("mock SNS certificate");
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(
                b"From: sender@outside.test\r\nTo: alice@example.test\r\n\r\nfrom S3",
            ),
        })
        .expect("mock S3 message");
    let body = serde_json::to_vec(&serde_json::json!({
        "Type": "Notification",
        "Message": SNS_S3_MESSAGE,
        "MessageId": "sns-s3-1",
        "Timestamp": "2025-01-01T00:00:00.000Z",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:test",
        "SignatureVersion": "2",
        "Signature": SNS_S3_SIGNATURE_V2,
        "SigningCertURL": SNS_CERT_URL
    }))
    .expect("serialize S3 SNS notification");
    let accepted = harness
        .app
        .request(Method::POST, "/api/inbound/ses", &[], Bytes::from(body))
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert_eq!(harness.queue.pending_len().expect("queued S3 inbound"), 1);
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded S3 request");
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[2].url,
        "https://s3.us-east-1.amazonaws.com/mailer-inbound/ses/abc.eml"
    );
    assert_eq!(requests[2].method, "GET");
    assert!(
        requests[2]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value.starts_with("AWS4-HMAC-SHA256"))
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test setup failures need actionable messages"
)]
async fn ses_inbound_auto_confirms_a_valid_sns_subscription() {
    let harness = support::setup().await;
    let timestamp = "2025-01-01T00:00:00.000Z";
    let subscribe_url = "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A123456789012%3Atest&Token=abc";
    let canonical = format!(
        "Message\nconfirmation\nMessageId\nsns-sub-1\nSubscribeURL\n{subscribe_url}\nTimestamp\n{timestamp}\nToken\nabc\nTopicArn\narn:aws:sns:us-east-1:123456789012:test\nType\nSubscriptionConfirmation\n"
    );
    let signature = "KJpyczBMfOdeWRJVCnnAaicKpDCtI/HfkrluElP6nfyeL6dkFl8tNHAH5W70Z1F/rTmbnkyzfngKD3heOJBekHexmOiiyfAno5slzcZXMAviaEs7qI3bBHjAhUXNLkJLk2Ro2kH6OSScXOTMrP/vmkurJdR627/+tJuHUnxi0s9MDN6sv9F666raonotef3CqHKDwR10JHFEDFtBY3J2KlT7820fOWG/f7vYvXiKWY9bU3mL9P8oU80tp1+DUVNFdR10rzJJ85O3L2O3OaiBHjq+K62kWTL8ah0gpiZIjnzYhJdjUJsdV3MAwIf5Zf7CP3JZgizsrAMFD61YvvWviw==";
    let body = serde_json::to_vec(&serde_json::json!({
        "Type": "SubscriptionConfirmation",
        "Message": "confirmation",
        "MessageId": "sns-sub-1",
        "SubscribeURL": subscribe_url,
        "Timestamp": timestamp,
        "Token": "abc",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:test",
        "SignatureVersion": "2",
        "Signature": signature,
        "SigningCertURL": SNS_CERT_URL
    }))
    .expect("serialize SNS subscription confirmation");
    assert!(canonical.contains("SubscribeURL\n"));
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(include_bytes!("sns_test_cert.pem")),
        })
        .expect("mock SNS cert");
    harness
        .http
        .push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::new(),
        })
        .expect("mock SNS confirm response");
    let confirmed = harness
        .app
        .request(Method::POST, "/api/inbound/ses", &[], Bytes::from(body))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(confirmed.body())
            .expect("confirmation response")["confirmed"],
        true
    );
}
