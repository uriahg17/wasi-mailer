//! Milestone D tests: FTS5 scoped search, rate limiting (429 + Retry-After), Resend provider, realtime events.

#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use http::StatusCode;
use serde_json::Value;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::config::SecretString;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::http_client::{HttpClient, HttpResponse, MemoryHttpClient};
use wasi_forge::mail::{MailTransport, MemoryMailTransport, OutboundEmail};
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::providers::ResendMailTransport;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn setup_app() -> TestApp {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;

    let state = Arc::new(AppState {
        db,
        store,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_690_000)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    TestApp::new(router)
}

async fn login(app: &TestApp, email: &str) -> String {
    let resp = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": email, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    TestApp::extract_cookie(&resp, DEFAULT_SESSION_COOKIE).unwrap_or_default()
}

#[tokio::test]
async fn fts5_search_scopes_by_mailbox_and_handles_malformed_queries() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;

    // Alice finds her private "Architecture" message
    let alice_res = app
        .get("/api/search?q=Architecture", &[("cookie", &alice)])
        .await;
    assert_eq!(alice_res.status(), StatusCode::OK);
    let alice_json: Value = serde_json::from_slice(alice_res.body()).unwrap_or_default();
    assert_eq!(alice_json["total"], 1);
    assert_eq!(alice_json["items"][0]["id"], "msg_alice_1");

    // Bob MUST NOT find Alice's private "Architecture" message (IDOR-safe FTS5)
    let bob_res = app
        .get("/api/search?q=Architecture", &[("cookie", &bob)])
        .await;
    assert_eq!(bob_res.status(), StatusCode::OK);
    let bob_json: Value = serde_json::from_slice(bob_res.body()).unwrap_or_default();
    assert_eq!(bob_json["total"], 0);

    // Malformed FTS5 punctuation never returns 500
    let weird = app
        .get("/api/search?q=***%22OR%22((()))", &[("cookie", &alice)])
        .await;
    assert_eq!(weird.status(), StatusCode::OK);
}

#[tokio::test]
async fn login_rate_limit_returns_429_with_retry_after() {
    let app = setup_app().await;
    // 10 attempts allowed per 60s window
    for _ in 0..10 {
        let resp = app
            .post_json(
                "/api/auth/login",
                &serde_json::json!({ "email": "brute@example.test", "password": "wrong" }),
                &[],
            )
            .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    // 11th attempt must be 429 Too Many Requests with Retry-After header
    let limited = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": "brute@example.test", "password": "wrong" }),
            &[],
        )
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(limited.headers().contains_key("retry-after"));
}

#[tokio::test]
async fn send_publishes_mailbox_scoped_realtime_event() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;

    let sent = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "to": ["bob@example.test"],
                "subject": "Realtime ping",
                "body_text": "Checking event bus"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(sent.status(), StatusCode::ACCEPTED);

    // Alice sees her mailbox:mb_alice event
    let alice_ev = app.get("/api/events?since=0", &[("cookie", &alice)]).await;
    let alice_json: Value = serde_json::from_slice(alice_ev.body()).unwrap_or_default();
    assert_eq!(alice_json["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(alice_json["events"][0]["event_type"], "message.queued");

    // Bob has no access to mb_alice -> sees 0 events
    let bob_ev = app.get("/api/events?since=0", &[("cookie", &bob)]).await;
    let bob_json: Value = serde_json::from_slice(bob_ev.body()).unwrap_or_default();
    assert_eq!(bob_json["events"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn resend_transport_sends_bearer_json_and_parses_receipt() {
    let http = Arc::new(MemoryHttpClient::new());
    let _ = http.push_response(HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Bytes::from_static(br#"{"id":"re_123456"}"#),
    });

    let transport = ResendMailTransport::new(
        Arc::clone(&http) as Arc<dyn HttpClient>,
        SecretString::new("re_test_key"),
    );

    let receipt = transport
        .send(OutboundEmail {
            envelope_from: "alice@example.test".to_owned(),
            envelope_to: vec!["bob@example.test".to_owned()],
            message_id: "<m99@example.test>".to_owned(),
            raw_mime: Bytes::from_static(
                b"From: alice@example.test\r\nTo: bob@example.test\r\nSubject: Hi Resend\r\n\r\nHello!",
            ),
        })
        .await
        .ok()
        .unwrap_or_else(|| unreachable!());

    assert_eq!(receipt.provider_message_id, "re_123456");

    let recorded = http.recorded_requests().unwrap_or_default();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].url, ResendMailTransport::DEFAULT_ENDPOINT);
    assert!(
        recorded[0]
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer re_test_key")
    );
}
