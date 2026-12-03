#![allow(missing_docs)]

use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::http_client::HttpResponse;
use wasi_forge::queue::QueueProducer;
use wasi_mailer::general::{load_general, save_general};
use wasi_mailer::inbound::{
    InboundConsumer, InboundJob, process_inbound_job_with_resolver_and_secret_and_http,
};
use wasi_mailer::push::{resolve_vapid_subject, save_subscription, send_to_user};
use wasi_mailer::scheduler::run_scheduled;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

const PUSH_ENDPOINT: &str = "https://fcm.googleapis.com/send/alice-token";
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
        "https://fcm.googleapis.com/send/alice-token-2",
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

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "native inbound push assertions require fixture setup"
)]
async fn native_inbound_consumer_runs_the_shared_post_delivery_push_hook() {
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
    let key = "test/native-web-push-inbound.eml";
    harness
        .state
        .store
        .put(
            key,
            Bytes::from_static(
                b"From: Native Sender <sender@outside.test>\r\nTo: alice@example.test\r\nSubject: Native push test\r\nMessage-ID: <native-push-1@outside.test>\r\n\r\nHello.",
            ),
            Some("message/rfc822"),
        )
        .await
        .expect("store inbound message");
    let job = InboundJob {
        idempotency_key: "native-web-push-inbound".to_owned(),
        envelope_from: "sender@outside.test".to_owned(),
        envelope_to: DEMO_ALICE_EMAIL.to_owned(),
        raw_storage_key: key.to_owned(),
        received_at: now,
    };
    harness
        .queue
        .enqueue(
            "inbound",
            Bytes::from(serde_json::to_vec(&job).expect("serialize job")),
            Some("native-web-push-inbound"),
        )
        .await
        .expect("enqueue inbound job");
    let consumer = InboundConsumer::with_push(
        harness.db.clone() as std::sync::Arc<dyn Database>,
        harness.state.store.clone(),
        harness.resolver.clone(),
        harness.http.clone(),
        harness.secret_key,
        Some("mailto:push@example.test".to_owned()),
    );
    let report = harness
        .queue
        .drain_with(&consumer, 3)
        .await
        .expect("drain inbound queue");
    assert_eq!(report.acked, 1);
    let requests = harness.http.recorded_requests().expect("push requests");
    assert_eq!(requests.len(), 1);
    let authorization = requests[0]
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value)
        .expect("VAPID authorization");
    let token = authorization
        .strip_prefix("vapid t=")
        .and_then(|value| value.split(", k=").next())
        .expect("VAPID token");
    let claims = token.split('.').nth(1).expect("VAPID claims");
    let claims: serde_json::Value = serde_json::from_slice(
        &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, claims)
            .expect("decode claims"),
    )
    .expect("parse claims");
    assert_eq!(claims["sub"], "mailto:push@example.test");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "VAPID subject precedence assertions require settings setup"
)]
async fn vapid_subject_prefers_runtime_then_general_settings_then_app_url_host() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    let mut settings = load_general(harness.db.as_ref())
        .await
        .expect("load general settings");
    settings.app_url = "https://mail.example.test".to_owned();
    settings.vapid_subject = Some("mailto:security@example.test".to_owned());
    save_general(harness.db.as_ref(), settings, now)
        .await
        .expect("save general settings");
    assert_eq!(
        resolve_vapid_subject(harness.db.as_ref(), Some("mailto:runtime@example.test"))
            .await
            .expect("runtime subject"),
        "mailto:runtime@example.test"
    );
    assert_eq!(
        resolve_vapid_subject(harness.db.as_ref(), None)
            .await
            .expect("general subject"),
        "mailto:security@example.test"
    );

    let mut settings = load_general(harness.db.as_ref())
        .await
        .expect("load general settings");
    settings.vapid_subject = None;
    save_general(harness.db.as_ref(), settings, now)
        .await
        .expect("clear general subject");
    assert_eq!(
        resolve_vapid_subject(harness.db.as_ref(), None)
            .await
            .expect("APP_URL fallback"),
        "mailto:postmaster@mail.example.test"
    );
}

#[tokio::test]
async fn subscription_endpoints_reject_non_https_private_and_unknown_hosts() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    for endpoint in [
        "http://fcm.googleapis.com/send/token",
        "https://127.0.0.1/send/token",
        "https://10.0.0.1/send/token",
        "https://192.168.0.2/send/token",
        "https://172.16.0.1/send/token",
        "https://[::1]/send/token",
        "https://[fd00::1]/send/token",
        "https://localhost/send/token",
        "https://mail.local/send/token",
        "https://push.example.test/send/token",
    ] {
        assert!(
            save_subscription(
                harness.db.as_ref(),
                "usr_alice",
                endpoint,
                UA_PUBLIC,
                AUTH_SECRET,
                &harness.secret_key,
                now,
            )
            .await
            .is_err(),
            "accepted {endpoint}"
        );
    }
}
