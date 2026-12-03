//! Milestone B end-to-end HTTP feature tests: drafts, validation, send permissions, MIME, threading.

#![allow(missing_docs)]

use std::sync::Arc;

use http::StatusCode;
use serde_json::Value;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::{MemoryObjectStore, ObjectStore};
use wasi_forge::testing::TestApp;
use wasi_mailer::outbound::process_outbound_job;
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn setup_app() -> (
    TestApp,
    Arc<MemoryMailTransport>,
    Arc<MemoryObjectStore>,
    Arc<AppState>,
) {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let transport = Arc::new(MemoryMailTransport::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;

    let state = Arc::new(AppState {
        db,
        store: Arc::clone(&store) as Arc<dyn ObjectStore>,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::clone(&transport) as Arc<dyn MailTransportResolver>,
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_672_000)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(Arc::clone(&state)).ok().unwrap_or_default();
    (TestApp::new(router), transport, store, state)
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
async fn draft_crud_and_send_with_threading_mime_and_bcc_privacy() {
    let (app, transport, store, state) = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let origin = "http://localhost:8787";

    // Create a draft replying to msg_alice_1 (<m1@example.test>, thread thr_1)
    let created = app
        .post_json(
            "/api/drafts",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "to": ["audit@partner.test"],
                "subject": "Re: Q4 Architecture Notes (with attachment)",
                "body_text": "Initial draft reply",
                "in_reply_to": "<m1@example.test>"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let draft_json: Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let draft_id = draft_json["id"].as_str().unwrap_or("").to_owned();
    assert_eq!(draft_json["thread_id"], "thr_1");

    // Update the draft
    let updated = app
        .put_json(
            &format!("/api/drafts/{draft_id}"),
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "to": ["audit@partner.test"],
                "subject": "Re: Q4 Architecture Notes (with attachment)",
                "body_text": "Updated draft reply body",
                "in_reply_to": "<m1@example.test>"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);

    // Send from the draft with Cc + Bcc
    let sent = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "to": ["audit@partner.test"],
                "cc": ["team@example.test"],
                "bcc": ["secret-bcc@example.test"],
                "subject": "Re: Q4 Architecture Notes (with attachment)",
                "body_text": "Final reply body",
                "body_html": "<p>Final <strong>reply</strong> body</p>",
                "in_reply_to": "<m1@example.test>",
                "draft_id": draft_id
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(sent.status(), StatusCode::ACCEPTED);
    let sent_json: Value = serde_json::from_slice(sent.body()).unwrap_or_default();
    assert_eq!(sent_json["thread_id"], "thr_1");
    let raw_key = sent_json["raw_storage_key"].as_str().unwrap_or("");
    assert!(raw_key.starts_with("outbound/mb_alice/"));
    let now = 1_764_672_000;
    let dispatch_at = sent_json["undo_until"].as_i64().unwrap_or(now) + 1;
    assert_eq!(
        process_outbound_job(
            state.db.as_ref(),
            state.store.as_ref(),
            state.transport_resolver.as_ref(),
            sent_json["id"].as_str().unwrap_or_default(),
            dispatch_at,
        )
        .await
        .unwrap_or_default(),
        "sent"
    );

    // Verify fake MailTransport recorded the outbound MIME with Bcc in envelope_to ONLY
    let recorded = transport.sent_messages().unwrap_or_default();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].envelope_from, DEMO_ALICE_EMAIL);
    assert!(
        recorded[0]
            .envelope_to
            .contains(&"secret-bcc@example.test".to_owned())
    );
    let mime_str = std::str::from_utf8(&recorded[0].raw_mime).unwrap_or("");
    assert!(mime_str.contains("In-Reply-To: <m1@example.test>"));
    assert!(mime_str.contains("References: <m1@example.test>"));
    assert!(!mime_str.contains("secret-bcc@example.test"));

    // Verify raw .eml was archived in ObjectStore
    let archived = store.get(raw_key).await.ok().flatten();
    assert!(archived.is_some());

    // Verify source draft was deleted upon send
    let drafts_list = app
        .get("/api/messages?folder=drafts", &[("cookie", &alice)])
        .await;
    let drafts_json: Value = serde_json::from_slice(drafts_list.body()).unwrap_or_default();
    assert_eq!(drafts_json["total"], 0);

    // Verify sent message appears in Sent folder
    let sent_list = app
        .get("/api/messages?folder=sent", &[("cookie", &alice)])
        .await;
    let sent_list_json: Value = serde_json::from_slice(sent_list.body()).unwrap_or_default();
    assert_eq!(sent_list_json["total"], 1);
}

#[tokio::test]
async fn send_validates_inputs_and_enforces_send_permission() {
    let (app, transport, _store, _state) = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Invalid email + empty subject -> 422 Unprocessable Entity
    let invalid = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "to": ["not-an-email"],
                "subject": "   ",
                "body_text": "hello"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Bob has only read_only on mb_team -> 403 Forbidden when trying to send from mb_team
    let forbidden = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_team",
                "to": ["alice@example.test"],
                "subject": "Unauthorized team send",
                "body_text": "Should fail"
            }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // Nothing was dispatched
    assert!(transport.sent_messages().unwrap_or_default().is_empty());
}
