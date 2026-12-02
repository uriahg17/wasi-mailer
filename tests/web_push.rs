#![allow(missing_docs)]

use bytes::Bytes;
use gol::db::{Database, SqlValue};
use gol::http_client::HttpResponse;
use http::{Method, StatusCode};
use mail_gol::inbound::{InboundJob, process_inbound_job_with_resolver_and_secret_and_http};
use mail_gol::push::{save_subscription, send_to_user};
use mail_gol::scheduler::run_scheduled;
use mail_gol::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

const PUSH_ENDPOINT: &str = "https://push.example.test/send/alice-token";
const UA_PUBLIC: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH_SECRET: &str = "BTBZMqHH6r4Tts7J_aSIgg";

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "push lifecycle assertions need actionable setup errors"
)]
async fn subscription_route_encrypts_secrets_and_removes_gone_subscriptions() {
    let harness = support::setup().await;
    let cookie = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let key_response = harness
        .app
        .request(
            Method::GET,
            "/api/settings/push/vapid-key",
            &[("cookie", &cookie)],
            Bytes::new(),
        )
        .await;
    assert_eq!(key_response.status(), StatusCode::OK);
    let first_key: serde_json::Value =
        serde_json::from_slice(key_response.body()).unwrap_or_default();
    let key_setting = harness
        .db
        .query_one(
            "SELECT value FROM app_settings WHERE key = 'web_push_vapid'",
            &[],
        )
        .await
        .expect("VAPID setting query")
        .expect("VAPID setting");
    let stored_keys: serde_json::Value =
        serde_json::from_str(&key_setting.text("value").expect("setting value"))
            .unwrap_or_default();
    assert_eq!(stored_keys["public_key"], first_key["public_key"]);
    assert!(
        !stored_keys["private_key_encrypted"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );
    assert_ne!(
        stored_keys["private_key_encrypted"],
        stored_keys["public_key"]
    );
    let saved = harness
        .app
        .post_json(
            "/api/settings/push/subscriptions",
            &serde_json::json!({
                "endpoint": PUSH_ENDPOINT,
                "keys": { "p256dh": UA_PUBLIC, "auth": AUTH_SECRET }
            }),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let stored = harness
        .db
        .query_one(
            "SELECT endpoint, auth_secret FROM push_subscriptions WHERE user_id = 'usr_alice'",
            &[],
        )
        .await
        .expect("subscription query")
        .expect("subscription row");
    assert_ne!(
        stored.text("endpoint").expect("encrypted endpoint"),
        PUSH_ENDPOINT
    );
    assert_ne!(
        stored.text("auth_secret").expect("encrypted auth"),
        AUTH_SECRET
    );
    save_subscription(
        harness.db.as_ref(),
        "usr_alice",
        "https://push.example.test/send/alice-token-2",
        UA_PUBLIC,
        AUTH_SECRET,
        &harness.secret_key,
        harness.state.clock.now_unix(),
    )
    .await
    .expect("save second subscription");

    harness
        .http
        .push_response(HttpResponse {
            status: 410,
            headers: Vec::new(),
            body: Bytes::new(),
        })
        .expect("queue push response");
    harness
        .http
        .push_response(HttpResponse {
            status: 404,
            headers: Vec::new(),
            body: Bytes::new(),
        })
        .expect("queue missing endpoint response");
    assert_eq!(
        send_to_user(
            harness.db.as_ref(),
            harness.http.as_ref(),
            &harness.secret_key,
            "usr_alice",
            &serde_json::json!({"title":"New message"}),
            harness.state.clock.now_unix(),
        )
        .await
        .expect("deliver push"),
        0
    );
    let requests = harness.http.recorded_requests().expect("recorded requests");
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().any(|request| request.url == PUSH_ENDPOINT));
    assert!(requests[0].headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("content-encoding") && value == "aes128gcm"
    }));
    assert!(requests[0].headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("authorization") && value.starts_with("vapid t=")
    }));
    let remaining = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM push_subscriptions WHERE user_id = 'usr_alice'",
            &[],
        )
        .await
        .expect("subscription count")
        .expect("count row");
    assert_eq!(remaining.i64("count").expect("count"), 0);
}

#[tokio::test]
async fn inbox_push_toggle_and_root_service_worker_are_served() {
    let harness = support::setup().await;
    let cookie = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let page = harness
        .app
        .request(
            Method::GET,
            "/settings/inbox",
            &[("cookie", &cookie)],
            Bytes::new(),
        )
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(page.body()).contains("settings-push-enabled"));
    let worker = harness
        .app
        .request(Method::GET, "/sw.js", &[], Bytes::new())
        .await;
    assert_eq!(worker.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(worker.body()).contains("addEventListener(\"push\""));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "reminder push assertions need actionable setup errors"
)]
async fn due_calendar_reminder_delivers_web_push() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    save_subscription(
        harness.db.as_ref(),
        "usr_alice",
        PUSH_ENDPOINT,
        UA_PUBLIC,
        AUTH_SECRET,
        &harness.secret_key,
        now,
    )
    .await
    .expect("save subscription");
    harness
        .db
        .execute(
            "INSERT INTO calendar_events (id, user_id, uid, title, description, location, starts_at, ends_at, all_day, created_at, updated_at, reminder_minutes, reminder_sent_at)
             VALUES (?, ?, ?, ?, '', '', ?, ?, FALSE, ?, ?, 5, NULL)",
            &[
                SqlValue::from("evt_push_reminder"),
                SqlValue::from("usr_alice"),
                SqlValue::from("evt-push-reminder@example.test"),
                SqlValue::from("Planning call"),
                SqlValue::from(now + 300),
                SqlValue::from(now + 900),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await
        .expect("insert reminder event");
    run_scheduled(&harness.state, now, "*/5 * * * *")
        .await
        .expect("run scheduler");
    let requests = harness.http.recorded_requests().expect("push requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, PUSH_ENDPOINT);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "inbound push assertions need actionable setup errors"
)]
async fn inbound_message_delivers_push_to_mailbox_users() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    save_subscription(
        harness.db.as_ref(),
        "usr_alice",
        PUSH_ENDPOINT,
        UA_PUBLIC,
        AUTH_SECRET,
        &harness.secret_key,
        now,
    )
    .await
    .expect("save subscription");
    let key = "test/web-push-inbound.eml";
    harness
        .state
        .store
        .put(
            key,
            Bytes::from_static(
                b"From: Sender <sender@outside.test>\r\nTo: alice@example.test\r\nSubject: Push test\r\nMessage-ID: <push-1@outside.test>\r\n\r\nHello.",
            ),
            Some("message/rfc822"),
        )
        .await
        .expect("store inbound message");
    let job = InboundJob {
        idempotency_key: "web-push-inbound".to_owned(),
        envelope_from: "sender@outside.test".to_owned(),
        envelope_to: DEMO_ALICE_EMAIL.to_owned(),
        raw_storage_key: key.to_owned(),
        received_at: now,
    };
    process_inbound_job_with_resolver_and_secret_and_http(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &job,
        Some(harness.resolver.as_ref()),
        &harness.secret_key,
        Some(harness.http.as_ref()),
    )
    .await
    .expect("process inbound message");
    assert_eq!(
        harness
            .http
            .recorded_requests()
            .expect("push requests")
            .len(),
        1
    );
}
