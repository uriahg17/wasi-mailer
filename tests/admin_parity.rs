//! Admin general settings authorization, audit, and mail policy coverage.

#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use gol::auth::DEFAULT_SESSION_COOKIE;
use gol::db::sqlite::SqliteDatabase;
use gol::db::{Database, run_migrations};
use gol::mail::MemoryMailTransport;
use gol::queue::{MemoryQueue, QueueOutcome};
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::storage::{MemoryObjectStore, ObjectStore};
use gol::testing::TestApp;
use http::StatusCode;
use mail_gol::inbound::{InboundJob, process_inbound_job};
use mail_gol::routes::{AppState, Clock, build_router};
use mail_gol::schema::MIGRATIONS;
use mail_gol::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct FixedClock;
impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        1_764_700_000
    }
}

#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn setup() -> (TestApp, Arc<SqliteDatabase>, Arc<MemoryObjectStore>) {
    let db = Arc::new(SqliteDatabase::in_memory().expect("test database"));
    let store = Arc::new(MemoryObjectStore::new());
    run_migrations(db.as_ref(), MIGRATIONS)
        .await
        .expect("migrations");
    seed_demo_data(db.as_ref(), store.as_ref())
        .await
        .expect("seed");
    let state = Arc::new(AppState {
        db: db.clone(),
        store: store.clone(),
        queue: Arc::new(MemoryQueue::new()),
        mail_transport: Arc::new(MemoryMailTransport::new()),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock),
        secure_cookies: false,
        secret_key: mail_gol::secret_box::key_from_secret(None),
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    (
        TestApp::new(build_router(state).expect("router")),
        db,
        store,
    )
}

#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": email, "password": DEMO_PASSWORD}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).expect("session cookie")
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn admin_general_is_persisted_audited_and_forbidden_to_members() {
    let (app, db, _) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let input = serde_json::json!({
        "workspace_name":"Example Mail", "app_url":"https://mail.example.test",
        "signup_mode":"invite", "trash_retention_days":60,
        "max_message_size_mb":1, "blocked_attachment_extensions":["EXE"," .Bat"],
        "default_timezone":"Europe/London"
    });
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/general", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.put_json(
            "/api/admin/general",
            &input,
            &[("cookie", &bob), ("origin", origin)]
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let updated = app
        .put_json(
            "/api/admin/general",
            &input,
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let repeated = app
        .put_json(
            "/api/admin/general",
            &input,
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(repeated.status(), StatusCode::OK);
    let settings = app.get("/api/admin/general", &[("cookie", &alice)]).await;
    let saved: serde_json::Value = serde_json::from_slice(settings.body()).expect("saved settings");
    assert_eq!(saved["workspace_name"], "Example Mail");
    assert_eq!(saved["blocked_attachment_extensions"][0], "exe");
    assert_eq!(saved["blocked_attachment_extensions"][1], "bat");
    let page = app.get("/general", &[("cookie", &alice)]).await;
    assert!(String::from_utf8_lossy(page.body()).contains("Example Mail"));
    let audit = db
        .query_one(
            "SELECT action FROM audit_logs WHERE action = 'admin.general.update'",
            &[],
        )
        .await
        .expect("audit query")
        .expect("audit row");
    assert_eq!(
        audit.text("action").expect("audit action"),
        "admin.general.update"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn general_policy_blocks_oversize_mail_and_flagged_attachments() {
    let (app, db, store) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let input = serde_json::json!({
        "workspace_name":"Example Mail", "app_url":"https://mail.example.test",
        "signup_mode":"closed", "trash_retention_days":30,
        "max_message_size_mb":1, "blocked_attachment_extensions":["exe"],
        "default_timezone":"UTC"
    });
    let updated = app
        .put_json(
            "/api/admin/general",
            &input,
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);

    let send = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice", "to":["recipient@example.test"],
                "subject":"Oversize", "body_text":"x".repeat(1_048_576)
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(send.status(), StatusCode::PAYLOAD_TOO_LARGE);

    store
        .put(
            "inbound/oversize",
            Bytes::from(vec![b'x'; 1_048_577]),
            Some("message/rfc822"),
        )
        .await
        .expect("store large inbound message");
    let oversize = InboundJob {
        idempotency_key: "oversize-policy-test".to_owned(),
        envelope_from: "sender@external.test".to_owned(),
        envelope_to: "alice@example.test".to_owned(),
        raw_storage_key: "inbound/oversize".to_owned(),
        received_at: 1_764_700_001,
    };
    assert!(matches!(
        process_inbound_job(db.as_ref(), store.as_ref(), &oversize)
            .await
            .expect("process oversize"),
        QueueOutcome::DeadLetter { .. }
    ));
    let mime = b"From: sender@external.test\r\nTo: alice@example.test\r\nSubject: Blocked extension\r\nMessage-ID: <general-policy@example.test>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"boundary\"\r\n\r\n--boundary\r\nContent-Type: text/plain\r\n\r\nHello\r\n--boundary\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"danger.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\nZGF0YQ==\r\n--boundary--\r\n";
    store
        .put(
            "inbound/blocked-attachment",
            Bytes::from_static(mime),
            Some("message/rfc822"),
        )
        .await
        .expect("store mime message");
    let attachment = InboundJob {
        idempotency_key: "blocked-attachment-policy-test".to_owned(),
        envelope_from: "sender@external.test".to_owned(),
        envelope_to: "alice@example.test".to_owned(),
        raw_storage_key: "inbound/blocked-attachment".to_owned(),
        received_at: 1_764_700_002,
    };
    assert!(matches!(
        process_inbound_job(db.as_ref(), store.as_ref(), &attachment)
            .await
            .expect("process attachment"),
        QueueOutcome::Ack
    ));
    let stored = db
        .query_one(
            "SELECT id, content_type FROM attachments WHERE filename = 'danger.exe'",
            &[],
        )
        .await
        .expect("attachment query")
        .expect("stored blocked attachment");
    assert_eq!(
        stored.text("content_type").expect("type"),
        "application/x-mail-gol-blocked"
    );
    let response = app
        .get(
            &format!(
                "/api/attachments/{}",
                stored.text("id").expect("attachment id")
            ),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
