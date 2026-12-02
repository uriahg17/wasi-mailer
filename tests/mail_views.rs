//! Typed mail view and mailbox-scope regression tests.

use std::sync::Arc;

use gol::auth::DEFAULT_SESSION_COOKIE;
use gol::db::sqlite::SqliteDatabase;
use gol::db::{Database, run_migrations};
use gol::mail::MemoryMailTransport;
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::storage::{MemoryObjectStore, ObjectStore};
use gol::testing::TestApp;
use http::StatusCode;
use mail_gol::access::{MailboxPermission, resolve_mailbox_scope};
use mail_gol::repo::{MailView, list_messages, message_counts};
use mail_gol::routes::{AppState, Clock, build_router};
use mail_gol::schema::MIGRATIONS;
use mail_gol::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};
use serde_json::Value;

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn seeded_db() -> gol::error::Result<Arc<SqliteDatabase>> {
    let db = Arc::new(SqliteDatabase::in_memory()?);
    run_migrations(db.as_ref(), MIGRATIONS).await?;
    let store = MemoryObjectStore::new();
    seed_demo_data(db.as_ref() as &dyn Database, &store as &dyn ObjectStore).await?;
    Ok(db)
}

async fn seeded_app() -> TestApp {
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
        mail_transport: Arc::new(MemoryMailTransport::new()),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_671_000)),
        secure_cookies: false,
        secret_key: mail_gol::secret_box::key_from_secret(None),
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    TestApp::new(build_router(state).ok().unwrap_or_default())
}

async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": email, "password": DEMO_PASSWORD}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).unwrap_or_default()
}

#[tokio::test]
async fn mail_views_apply_folder_snooze_and_star_filters() -> gol::error::Result<()> {
    let db = seeded_db().await?;
    let scope =
        resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly).await?;
    let now = 1_764_670_100;
    let inbox = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        gol::PageRequest::default(),
        now,
    )
    .await?;
    assert!(
        !inbox
            .items
            .iter()
            .any(|message| message.id == "msg_alice_snoozed")
    );
    assert!(
        inbox
            .items
            .iter()
            .any(|message| message.id == "msg_alice_1")
    );
    let starred = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Starred,
        Some("mb_alice"),
        gol::PageRequest::default(),
        now,
    )
    .await?;
    assert!(
        starred
            .items
            .iter()
            .any(|message| message.id == "msg_alice_1")
    );
    let snoozed = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Snoozed,
        Some("mb_alice"),
        gol::PageRequest::default(),
        now,
    )
    .await?;
    assert_eq!(snoozed.items.len(), 1);
    assert_eq!(snoozed.items[0].id, "msg_alice_snoozed");
    let spam = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Spam,
        Some("mb_alice"),
        gol::PageRequest::default(),
        now,
    )
    .await?;
    assert_eq!(spam.items.len(), 2);
    let receipts = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Folder("receipts".to_owned()),
        Some("mb_alice"),
        gol::PageRequest::default(),
        now,
    )
    .await?;
    assert_eq!(receipts.items.len(), 1);
    assert_eq!(receipts.items[0].id, "msg_alice_receipt");

    let counts = message_counts(db.as_ref(), &scope, Some("mb_alice"), now).await?;
    assert_eq!(counts.snoozed, 1);
    assert_eq!(counts.spam_unread, 2);
    assert_eq!(counts.folders.get("receipts"), Some(&1));
    Ok(())
}

#[tokio::test]
async fn typed_views_reject_mailboxes_outside_the_resolved_scope() -> gol::error::Result<()> {
    let db = seeded_db().await?;
    let scope = resolve_mailbox_scope(db.as_ref(), "usr_bob", MailboxPermission::ReadOnly).await?;
    let result = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        gol::PageRequest::default(),
        1_764_670_100,
    )
    .await;
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
async fn mail_view_apis_cover_folder_snooze_spam_and_message_metadata() {
    let app = seeded_app().await;
    let alice_cookie = login(&app, DEMO_ALICE_EMAIL).await;
    let alice_headers = [
        ("cookie", alice_cookie.as_str()),
        ("origin", "http://localhost:8787"),
    ];

    let create = app
        .post_json(
            "/api/folders",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "name": "Automation",
                "color": "#2277aa"
            }),
            &alice_headers,
        )
        .await;
    assert_eq!(create.status(), StatusCode::OK);
    let created: Value = serde_json::from_slice(create.body()).unwrap_or_default();
    let folder_id = created["id"].as_str().unwrap_or_default();
    assert_eq!(created["slug"], "automation");

    let update = app
        .put_json(
            &format!("/api/folders/{folder_id}"),
            &serde_json::json!({"name": "Receipts 2025", "color": "#00aa55"}),
            &alice_headers,
        )
        .await;
    assert_eq!(update.status(), StatusCode::OK);
    assert_eq!(
        app.delete(&format!("/api/folders/{folder_id}"), &alice_headers)
            .await
            .status(),
        StatusCode::OK
    );
    let folders = app.get("/api/folders", &[("cookie", &alice_cookie)]).await;
    let folders_json: Value = serde_json::from_slice(folders.body()).unwrap_or_default();
    let spam_folder_id = folders_json["folders"]
        .as_array()
        .and_then(|folders| {
            folders
                .iter()
                .find(|folder| folder["system_role"] == "spam")
        })
        .and_then(|folder| folder["id"].as_str())
        .unwrap_or_default();
    assert_eq!(
        app.delete(&format!("/api/folders/{spam_folder_id}"), &alice_headers)
            .await
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let original = app
        .get(
            "/api/messages/msg_alice_spam_1/original",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(original.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(original.body()).contains("X-Spam-Flag: YES"));
    let authentication = app
        .get(
            "/api/messages/msg_alice_spam_1/authentication",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(authentication.status(), StatusCode::OK);

    let snooze = app
        .post_json(
            "/api/messages/msg_alice_1/snooze",
            &serde_json::json!({"until": 1_764_672_000}),
            &alice_headers,
        )
        .await;
    assert_eq!(snooze.status(), StatusCode::OK);
    let unsnooze = app
        .delete("/api/messages/msg_alice_1/snooze", &alice_headers)
        .await;
    assert_eq!(unsnooze.status(), StatusCode::OK);

    let bob_cookie = login(&app, DEMO_BOB_EMAIL).await;
    let inaccessible = app
        .get(
            "/api/messages/msg_alice_spam_1/original",
            &[("cookie", &bob_cookie)],
        )
        .await;
    assert_eq!(inaccessible.status(), StatusCode::NOT_FOUND);

    let bulk_spam = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_alice_1"], "action": "spam"}),
            &alice_headers,
        )
        .await;
    assert_eq!(bulk_spam.status(), StatusCode::OK);
    let empty_spam = app
        .post_json(
            "/api/messages/empty",
            &serde_json::json!({"view": "spam", "mailbox_id": "mb_alice"}),
            &alice_headers,
        )
        .await;
    assert_eq!(empty_spam.status(), StatusCode::OK);
    let emptied: Value = serde_json::from_slice(empty_spam.body()).unwrap_or_default();
    assert_eq!(emptied["deleted"], 3);
}
