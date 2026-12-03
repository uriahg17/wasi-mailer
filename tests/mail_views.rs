//! Typed mail view and mailbox-scope regression tests.

use std::sync::Arc;

use http::StatusCode;
use serde_json::Value;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, run_migrations};
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::{MemoryObjectStore, ObjectStore};
use wasi_forge::testing::TestApp;
use wasi_mailer::access::{MailboxPermission, resolve_mailbox_scope};
use wasi_mailer::repo::{MailView, list_messages, message_counts, set_message_read};
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn seeded_db() -> wasi_forge::error::Result<Arc<SqliteDatabase>> {
    let db = Arc::new(SqliteDatabase::in_memory()?);
    run_migrations(db.as_ref(), MIGRATIONS).await?;
    let store = MemoryObjectStore::new();
    seed_demo_data(db.as_ref() as &dyn Database, &store as &dyn ObjectStore).await?;
    Ok(db)
}

async fn add_message(
    db: &dyn Database,
    id: &str,
    mailbox_id: &str,
    folder_role: &str,
    received_at: i64,
) -> wasi_forge::error::Result<()> {
    let folder_id = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = ? AND system_role = ?",
            &[mailbox_id.into(), folder_role.into()],
        )
        .await?
        .ok_or_else(|| wasi_forge::error::ForgeError::NotFound("test folder not found".to_owned()))?
        .text("id")?;
    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, sender_name, sender_address,
             recipient_addresses, subject, snippet, body_text, is_read, is_starred, received_at)
         VALUES (?, ?, ?, ?, 'Test Sender', 'sender@example.test', 'alice@example.test',
                 ?, 'test message', 'test message', 0, 0, ?)",
        &[
            id.into(),
            mailbox_id.into(),
            folder_id.into(),
            format!("thread_{id}").into(),
            id.into(),
            received_at.into(),
        ],
    )
    .await?;
    Ok(())
}

async fn seeded_app() -> (TestApp, Arc<SqliteDatabase>, Arc<MemoryObjectStore>) {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;
    let db_state: Arc<dyn Database> = db.clone();
    let store_state: Arc<dyn ObjectStore> = store.clone();
    let state = Arc::new(AppState {
        db: db_state,
        store: store_state,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_671_000)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    (
        TestApp::new(build_router(state).ok().unwrap_or_default()),
        db,
        store,
    )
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

fn rendered_row<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!(r#"data-msg-row="{id}""#);
    let Some(start) = html.find(&marker) else {
        return "";
    };
    let Some(end) = html[start..].find("</div>").map(|offset| start + offset) else {
        return &html[start..];
    };
    &html[start..end]
}

fn rendered_bulk_toolbar(html: &str) -> &str {
    let marker = r#"id="toolbar-bulk""#;
    let Some(start) = html.find(marker) else {
        return "";
    };
    let Some(end) = html[start..].find("</div>").map(|offset| start + offset) else {
        return &html[start..];
    };
    &html[start..end]
}

#[tokio::test]
async fn message_rows_render_actions_for_each_folder_role() -> wasi_forge::error::Result<()> {
    let (app, db, _) = seeded_app().await;
    let cookie = login(&app, DEMO_ALICE_EMAIL).await;
    for (id, role) in [
        ("row_inbox", "inbox"),
        ("row_spam", "spam"),
        ("row_trash", "trash"),
        ("row_sent", "sent"),
        ("row_draft", "drafts"),
        ("row_scheduled", "scheduled"),
        ("row_archive", "archive"),
        ("row_snoozed", "inbox"),
    ] {
        add_message(db.as_ref(), id, "mb_alice", role, 1_764_671_000).await?;
    }
    db.execute(
        "UPDATE messages SET snoozed_until = ? WHERE id = ?",
        &[1_764_672_000.into(), "row_snoozed".into()],
    )
    .await?;

    for (path, id) in [
        ("/inbox", "row_inbox"),
        ("/spam", "row_spam"),
        ("/trash", "row_trash"),
        ("/sent", "row_sent"),
        ("/drafts", "row_draft"),
        ("/scheduled", "row_scheduled"),
        ("/archived", "row_archive"),
        ("/snoozed", "row_snoozed"),
    ] {
        let response = app.get(path, &[("cookie", &cookie)]).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let html = String::from_utf8_lossy(response.body()).into_owned();
        let row = rendered_row(&html, id);
        match id {
            "row_spam" => {
                assert!(row.contains(r#"data-row-act="not_spam""#));
                assert!(row.contains(r#"data-row-act="delete_forever""#));
                assert!(!row.contains("data-star-btn="));
                for action in ["spam", "archive", "snooze"] {
                    assert!(!row.contains(&format!(r#"data-row-act="{action}""#)));
                }
                let toolbar = rendered_bulk_toolbar(&html);
                for action in ["spam", "snooze", "archive", "star"] {
                    assert!(!toolbar.contains(&format!(r#"data-bulk-act="{action}""#)));
                }
                assert!(!toolbar.contains("data-bulk-move"));
            }
            "row_trash" => {
                assert!(row.contains(r#"data-row-act="inbox""#));
                assert!(row.contains(r#"title="Restore""#));
                assert!(row.contains(r#"data-row-act="delete_forever""#));
                assert!(!row.contains("data-star-btn="));
                let toolbar = rendered_bulk_toolbar(&html);
                assert!(toolbar.contains(r#"data-bulk-act="inbox""#));
                assert!(toolbar.contains(r#"title="Restore""#));
                assert!(!toolbar.contains("data-bulk-move"));
            }
            "row_snoozed" => {
                assert!(row.contains(r#"data-row-act="unsnooze""#));
                assert!(!row.contains(r#"data-row-act="snooze""#));
                assert!(row.contains("data-star-btn="));
                assert!(row.contains(r#"d="M4 20L20 4""#));
                assert!(!html.contains("◷"));
            }
            "row_sent" => {
                assert!(row.contains("data-star-btn="));
                assert!(row.contains(r#"data-row-act="trash""#));
                assert_eq!(row.matches("data-row-act=").count(), 1);
            }
            "row_draft" | "row_scheduled" => {
                assert!(!row.contains("data-star-btn="));
                assert!(row.contains(r#"data-row-act="trash""#));
                assert_eq!(row.matches("data-row-act=").count(), 1);
            }
            "row_archive" => {
                assert!(row.contains("data-star-btn="));
                assert!(row.contains(r#"data-row-act="inbox""#));
                assert!(row.contains(r#"data-row-act="trash""#));
                assert!(row.contains(r#"data-row-act="spam""#));
                assert!(!row.contains(r#"data-row-act="archive""#));
                assert!(!row.contains(r#"data-row-act="snooze""#));
            }
            _ => {
                assert!(row.contains("data-star-btn="));
                for action in ["archive", "trash", "spam", "snooze", "read"] {
                    assert!(row.contains(&format!(r#"data-row-act="{action}""#)));
                }
            }
        }
    }

    let custom_folder = app
        .get(
            "/inbox?folder=receipts&mailbox_id=mb_alice",
            &[("cookie", &cookie)],
        )
        .await;
    assert_eq!(custom_folder.status(), StatusCode::OK);
    let custom_html = String::from_utf8_lossy(custom_folder.body()).into_owned();
    let custom_toolbar = rendered_bulk_toolbar(&custom_html);
    assert!(custom_toolbar.contains("data-bulk-move"));
    assert!(!custom_toolbar.contains(r#"<option value="receipts""#));

    let starred = app.get("/starred", &[("cookie", &cookie)]).await;
    assert_eq!(starred.status(), StatusCode::OK);
    let starred_html = String::from_utf8_lossy(starred.body()).into_owned();
    let starred_toolbar = rendered_bulk_toolbar(&starred_html);
    assert!(starred_toolbar.contains(r#"data-bulk-act="unstar""#));
    assert!(!starred_toolbar.contains(r#"data-bulk-act="star""#));

    let detail = app
        .get("/api/messages/row_inbox", &[("cookie", &cookie)])
        .await;
    assert_eq!(detail.status(), StatusCode::OK);
    let detail: Value = serde_json::from_slice(detail.body()).unwrap_or_default();
    assert_eq!(detail["summary"]["folder_role"], "inbox");
    Ok(())
}

#[tokio::test]
async fn empty_mail_views_render_specific_states_without_empty_actions()
-> wasi_forge::error::Result<()> {
    let (app, db, _) = seeded_app().await;
    let cookie = login(&app, DEMO_ALICE_EMAIL).await;
    db.execute(
        "UPDATE messages SET snoozed_until = NULL WHERE mailbox_id = ?",
        &["mb_alice".into()],
    )
    .await?;

    let snoozed = app.get("/snoozed", &[("cookie", &cookie)]).await;
    assert_eq!(snoozed.status(), StatusCode::OK);
    let snoozed_html = String::from_utf8_lossy(snoozed.body()).into_owned();
    assert!(snoozed_html.contains("Nothing snoozed"));
    assert!(!snoozed_html.contains("No messages in this folder"));

    db.execute(
        "UPDATE messages SET folder_id = (
            SELECT id FROM folders WHERE mailbox_id = ? AND system_role = 'inbox'
         ) WHERE mailbox_id = ? AND folder_id IN (
            SELECT id FROM folders WHERE mailbox_id = ? AND system_role = 'spam'
         )",
        &["mb_alice".into(), "mb_alice".into(), "mb_alice".into()],
    )
    .await?;
    let spam = app.get("/spam", &[("cookie", &cookie)]).await;
    assert_eq!(spam.status(), StatusCode::OK);
    let spam_html = String::from_utf8_lossy(spam.body()).into_owned();
    assert!(spam_html.contains("No spam"));
    assert!(!spam_html.contains("data-empty-view"));
    Ok(())
}

#[tokio::test]
async fn bulk_star_and_unstar_update_message_state() -> wasi_forge::error::Result<()> {
    let (app, db, _) = seeded_app().await;
    add_message(
        db.as_ref(),
        "bulk_star_test",
        "mb_alice",
        "inbox",
        1_764_671_000,
    )
    .await?;
    let cookie = login(&app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", cookie.as_str()),
        ("origin", "http://localhost:8787"),
    ];

    for (action, expected) in [("star", true), ("unstar", false)] {
        let response = app
            .post_json(
                "/api/messages/bulk",
                &serde_json::json!({"ids": ["bulk_star_test"], "action": action}),
                &headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let Some(starred_row) = db
            .query_one(
                "SELECT is_starred FROM messages WHERE id = ?",
                &["bulk_star_test".into()],
            )
            .await?
        else {
            return Err(wasi_forge::error::ForgeError::NotFound(
                "test message not found".to_owned(),
            ));
        };
        let starred = starred_row.bool("is_starred")?;
        assert_eq!(starred, expected, "{action}");
    }
    Ok(())
}

#[tokio::test]
async fn unread_counts_change_for_starred_snoozed_archive_and_trash()
-> wasi_forge::error::Result<()> {
    let (_, db, _) = seeded_app().await;
    let scope =
        resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly).await?;
    let now = 1_764_671_000;
    for (id, role) in [
        ("count_starred", "inbox"),
        ("count_snoozed", "inbox"),
        ("count_archived", "archive"),
        ("count_trash", "trash"),
    ] {
        add_message(db.as_ref(), id, "mb_alice", role, now).await?;
    }
    db.execute(
        "UPDATE messages SET is_starred = 1 WHERE id = ?",
        &["count_starred".into()],
    )
    .await?;
    db.execute(
        "UPDATE messages SET snoozed_until = ? WHERE id = ?",
        &[1_764_672_000.into(), "count_snoozed".into()],
    )
    .await?;

    let before = message_counts(db.as_ref(), &scope, Some("mb_alice"), now).await?;
    assert!(set_message_read(db.as_ref(), &scope, "count_starred", true).await?);
    assert!(set_message_read(db.as_ref(), &scope, "count_snoozed", true).await?);
    assert!(set_message_read(db.as_ref(), &scope, "count_archived", true).await?);
    assert!(set_message_read(db.as_ref(), &scope, "count_trash", true).await?);
    let after = message_counts(db.as_ref(), &scope, Some("mb_alice"), now).await?;

    assert_eq!(before.starred - after.starred, 1);
    assert_eq!(before.snoozed - after.snoozed, 1);
    assert_eq!(before.archived_unread - after.archived_unread, 1);
    assert_eq!(before.trash - after.trash, 1);
    Ok(())
}

#[tokio::test]
async fn message_mutations_publish_realtime_count_events() {
    let (app, _, _) = seeded_app().await;
    let alice_cookie = login(&app, DEMO_ALICE_EMAIL).await;
    let response = app
        .post_json(
            "/api/messages/msg_alice_1/read",
            &serde_json::json!({"is_read": true}),
            &[
                ("cookie", &alice_cookie),
                ("origin", "http://localhost:8787"),
            ],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let events = app
        .get("/api/events?since=0", &[("cookie", &alice_cookie)])
        .await;
    let events: Value = serde_json::from_slice(events.body()).unwrap_or_default();
    assert!(events["events"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|event| event["event_type"] == "message.counts")
    }));
}

async fn add_unread_thread(db: &dyn Database, mailbox_id: &str, thread_id: &str, ids: &[&str]) {
    for id in ids {
        let _ = add_message(db, id, mailbox_id, "inbox", 1_764_671_000).await;
        let _ = db
            .execute(
                "UPDATE messages SET thread_id = ? WHERE id = ?",
                &[thread_id.into(), (*id).into()],
            )
            .await;
    }
}

async fn inbox_unread_count(app: &TestApp, cookie: &str) -> u64 {
    let response = app
        .get(
            "/api/messages/counts?mailbox_id=mb_alice",
            &[("cookie", cookie)],
        )
        .await;
    serde_json::from_slice::<Value>(response.body())
        .ok()
        .and_then(|value| value["inbox_unread"].as_u64())
        .unwrap_or(0)
}

#[tokio::test]
async fn read_thread_updates_all_messages_but_single_read_updates_one() {
    let (app, db, _) = seeded_app().await;
    let cookie = login(&app, DEMO_ALICE_EMAIL).await;
    add_unread_thread(
        db.as_ref(),
        "mb_alice",
        "thread_read_all",
        &["thread_read_all_1", "thread_read_all_2"],
    )
    .await;
    let before = inbox_unread_count(&app, &cookie).await;
    let response = app
        .post_json(
            "/api/messages/thread_read_all_1/read",
            &serde_json::json!({"is_read":true,"thread":true}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(before - inbox_unread_count(&app, &cookie).await, 2);

    add_unread_thread(
        db.as_ref(),
        "mb_alice",
        "thread_read_one",
        &["thread_read_one_1", "thread_read_one_2"],
    )
    .await;
    let before = inbox_unread_count(&app, &cookie).await;
    let response = app
        .post_json(
            "/api/messages/thread_read_one_1/read",
            &serde_json::json!({"is_read":true}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(before - inbox_unread_count(&app, &cookie).await, 1);
}

#[tokio::test]
async fn thread_read_is_mailbox_scoped_and_bulk_read_can_cover_thread() {
    let (app, db, _) = seeded_app().await;
    let alice_cookie = login(&app, DEMO_ALICE_EMAIL).await;
    add_unread_thread(
        db.as_ref(),
        "mb_alice",
        "thread_scoped_read",
        &["thread_scoped_read_1", "thread_scoped_read_2"],
    )
    .await;
    add_unread_thread(
        db.as_ref(),
        "mb_bob",
        "thread_scoped_read",
        &["thread_scoped_read_bob"],
    )
    .await;
    let response = app
        .post_json(
            "/api/messages/thread_scoped_read_1/read",
            &serde_json::json!({"is_read":true,"thread":true}),
            &[
                ("cookie", &alice_cookie),
                ("origin", "http://localhost:8787"),
            ],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bob = db
        .query_one(
            "SELECT is_read FROM messages WHERE id = ? AND mailbox_id = ?",
            &["thread_scoped_read_bob".into(), "mb_bob".into()],
        )
        .await
        .ok()
        .flatten();
    assert_eq!(bob.and_then(|row| row.bool("is_read").ok()), Some(false));

    add_unread_thread(
        db.as_ref(),
        "mb_alice",
        "thread_bulk_read",
        &["thread_bulk_read_1", "thread_bulk_read_2"],
    )
    .await;
    let response = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids":["thread_bulk_read_1"],"action":"read","thread":true}),
            &[
                ("cookie", &alice_cookie),
                ("origin", "http://localhost:8787"),
            ],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let unread = db
        .query_one(
            "SELECT COUNT(*) AS count FROM messages WHERE mailbox_id = ? AND thread_id = ? AND is_read = 0",
            &["mb_alice".into(), "thread_bulk_read".into()],
        )
        .await
        .ok()
        .flatten()
        .and_then(|row| row.i64("count").ok())
        .unwrap_or(-1);
    assert_eq!(unread, 0);
}

#[tokio::test]
async fn api_responses_are_not_cached_and_static_policy_is_preserved() {
    let (app, _, _) = seeded_app().await;
    let cookie = login(&app, DEMO_ALICE_EMAIL).await;
    let counts = app
        .get("/api/messages/counts", &[("cookie", &cookie)])
        .await;
    assert_eq!(
        counts
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let css = app.get("/static/app.css", &[]).await;
    assert_eq!(
        css.headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
}

#[tokio::test]
async fn mail_views_apply_folder_snooze_and_star_filters() -> wasi_forge::error::Result<()> {
    let db = seeded_db().await?;
    for (id, role, received_at) in [
        ("view_sent", "sent", 1_764_670_300),
        ("view_draft", "drafts", 1_764_670_290),
        ("view_scheduled", "scheduled", 1_764_670_280),
        ("view_trash", "trash", 1_764_670_270),
    ] {
        add_message(db.as_ref(), id, "mb_alice", role, received_at).await?;
    }
    db.execute(
        "UPDATE messages SET is_starred = 1 WHERE id IN ('view_trash', 'msg_alice_spam_1')",
        &[],
    )
    .await?;
    let scope =
        resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly).await?;
    let now = 1_764_670_100;
    let inbox = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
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
        !inbox
            .items
            .iter()
            .any(|message| message.id == "msg_alice_2")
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
        wasi_forge::PageRequest::default(),
        now,
    )
    .await?;
    assert!(
        starred
            .items
            .iter()
            .any(|message| message.id == "msg_alice_1")
    );
    assert!(
        !starred
            .items
            .iter()
            .any(|message| { matches!(message.id.as_str(), "view_trash" | "msg_alice_spam_1") })
    );
    let snoozed = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Snoozed,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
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
        wasi_forge::PageRequest::default(),
        now,
    )
    .await?;
    assert_eq!(spam.items.len(), 2);
    let receipts = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Folder("receipts".to_owned()),
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        now,
    )
    .await?;
    assert_eq!(receipts.items.len(), 1);
    assert_eq!(receipts.items[0].id, "msg_alice_receipt");
    for (view, expected_id) in [
        (MailView::Sent, "view_sent"),
        (MailView::Drafts, "view_draft"),
        (MailView::Scheduled, "view_scheduled"),
        (MailView::Archived, "msg_alice_2"),
        (MailView::Trash, "view_trash"),
    ] {
        let page = list_messages(
            db.as_ref(),
            &scope,
            &view,
            Some("mb_alice"),
            wasi_forge::PageRequest::default(),
            now,
        )
        .await?;
        assert!(page.items.iter().any(|message| message.id == expected_id));
    }

    let counts = message_counts(db.as_ref(), &scope, Some("mb_alice"), now).await?;
    assert_eq!(counts.snoozed, 0);
    assert_eq!(counts.scheduled, 1);
    assert_eq!(counts.drafts, 1);
    assert_eq!(counts.trash, 1);
    assert_eq!(counts.spam_unread, 2);
    assert_eq!(counts.folders.get("receipts"), Some(&1));
    Ok(())
}

#[tokio::test]
async fn typed_views_reject_mailboxes_outside_the_resolved_scope() -> wasi_forge::error::Result<()>
{
    let db = seeded_db().await?;
    let scope = resolve_mailbox_scope(db.as_ref(), "usr_bob", MailboxPermission::ReadOnly).await?;
    let result = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        1_764_670_100,
    )
    .await;
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
async fn mail_view_apis_cover_folder_snooze_spam_and_message_metadata()
-> wasi_forge::error::Result<()> {
    let (app, db, store) = seeded_app().await;
    add_message(
        db.as_ref(),
        "msg_bob_trash",
        "mb_bob",
        "trash",
        1_764_671_010,
    )
    .await?;
    add_message(
        db.as_ref(),
        "msg_nav_newest",
        "mb_alice",
        "inbox",
        1_764_671_020,
    )
    .await?;
    add_message(
        db.as_ref(),
        "msg_nav_oldest",
        "mb_alice",
        "inbox",
        1_764_671_015,
    )
    .await?;
    add_message(
        db.as_ref(),
        "msg_bulk_actions",
        "mb_alice",
        "inbox",
        1_764_671_005,
    )
    .await?;
    add_message(
        db.as_ref(),
        "msg_alice_trash",
        "mb_alice",
        "trash",
        1_764_671_002,
    )
    .await?;
    add_message(
        db.as_ref(),
        "msg_spam_delete",
        "mb_alice",
        "spam",
        1_764_671_001,
    )
    .await?;
    let alice_cookie = login(&app, DEMO_ALICE_EMAIL).await;
    let alice_headers = [
        ("cookie", alice_cookie.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let counts = app
        .get(
            "/api/messages/counts?mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(counts.status(), StatusCode::OK);
    let counts_json: Value = serde_json::from_slice(counts.body()).unwrap_or_default();
    assert_eq!(counts_json["inbox_unread"], 4);
    assert_eq!(counts_json["starred"], 1);
    assert_eq!(counts_json["snoozed"], 0);
    assert_eq!(counts_json["scheduled"], 0);
    assert_eq!(counts_json["drafts"], 0);
    assert_eq!(counts_json["spam_unread"], 3);
    assert_eq!(counts_json["trash"], 1);
    assert_eq!(counts_json["folders"]["receipts"], 1);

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
    assert_eq!(
        app.put_json(
            &format!("/api/folders/{spam_folder_id}"),
            &serde_json::json!({"name": "Not Spam"}),
            &alice_headers,
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let custom_folder_ids = folders_json["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|folder| folder["system_role"].is_null())
        .filter_map(|folder| folder["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let reorder = app
        .post_json(
            "/api/folders/reorder",
            &serde_json::json!({
                "mailbox_id": "mb_alice",
                "ids": custom_folder_ids.iter().rev().collect::<Vec<_>>()
            }),
            &alice_headers,
        )
        .await;
    assert_eq!(reorder.status(), StatusCode::OK);

    let original = app
        .get(
            "/api/messages/msg_alice_spam_1/original",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(original.status(), StatusCode::OK);
    assert_eq!(
        original
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert!(String::from_utf8_lossy(original.body()).contains("X-Spam-Flag: YES"));
    let authentication = app
        .get(
            "/api/messages/msg_alice_spam_1/authentication",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(authentication.status(), StatusCode::OK);

    let navigation = app
        .get(
            "/api/messages/navigation?id=msg_nav_newest&view=inbox&mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(navigation.status(), StatusCode::OK);
    let navigation_json: Value = serde_json::from_slice(navigation.body()).unwrap_or_default();
    assert_eq!(navigation_json["next_id"], "msg_nav_oldest");
    let previous_navigation = app
        .get(
            "/api/messages/navigation?id=msg_nav_oldest&view=inbox&mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    let previous_navigation_json: Value =
        serde_json::from_slice(previous_navigation.body()).unwrap_or_default();
    assert_eq!(previous_navigation_json["prev_id"], "msg_nav_newest");

    for action in [
        "archive", "trash", "spam", "not_spam", "inbox", "read", "unread", "star", "unstar",
        "move", "snooze", "unsnooze",
    ] {
        let response = app
            .post_json(
                "/api/messages/bulk",
                &serde_json::json!({
                    "ids": ["msg_bulk_actions"],
                    "action": action,
                    "folder_slug": "receipts",
                    "until": 1_764_672_000
                }),
                &alice_headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK, "bulk action {action}");
    }
    let forbidden_delete = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_bulk_actions"], "action": "delete_forever"}),
            &alice_headers,
        )
        .await;
    assert_eq!(forbidden_delete.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let trash_action = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_bulk_actions"], "action": "trash"}),
            &alice_headers,
        )
        .await;
    assert_eq!(trash_action.status(), StatusCode::OK);
    let permanent_delete = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_bulk_actions"], "action": "delete_forever"}),
            &alice_headers,
        )
        .await;
    assert_eq!(permanent_delete.status(), StatusCode::OK);
    let spam_delete = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_spam_delete"], "action": "delete_forever"}),
            &alice_headers,
        )
        .await;
    assert_eq!(spam_delete.status(), StatusCode::OK);

    let snooze = app
        .post_json(
            "/api/messages/msg_alice_1/snooze",
            &serde_json::json!({"until": 1_764_672_000}),
            &alice_headers,
        )
        .await;
    assert_eq!(snooze.status(), StatusCode::OK);
    let inbox_during_snooze = app
        .get(
            "/api/messages?folder=inbox&mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    let inbox_during_snooze: Value =
        serde_json::from_slice(inbox_during_snooze.body()).unwrap_or_default();
    assert!(
        !inbox_during_snooze["items"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|message| message["id"] == "msg_alice_1")
    );
    let snoozed_view = app
        .get(
            "/api/messages?folder=snoozed&mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    let snoozed_view: Value = serde_json::from_slice(snoozed_view.body()).unwrap_or_default();
    assert!(
        snoozed_view["items"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|message| message["id"] == "msg_alice_1")
    );
    let unsnooze = app
        .delete("/api/messages/msg_alice_1/snooze", &alice_headers)
        .await;
    assert_eq!(unsnooze.status(), StatusCode::OK);
    let inbox_after_unsnooze = app
        .get(
            "/api/messages?folder=inbox&mailbox_id=mb_alice",
            &[("cookie", &alice_cookie)],
        )
        .await;
    let inbox_after_unsnooze: Value =
        serde_json::from_slice(inbox_after_unsnooze.body()).unwrap_or_default();
    assert!(
        inbox_after_unsnooze["items"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|message| message["id"] == "msg_alice_1")
    );

    let bob_cookie = login(&app, DEMO_BOB_EMAIL).await;
    let inaccessible = app
        .get(
            "/api/messages/msg_alice_spam_1/original",
            &[("cookie", &bob_cookie)],
        )
        .await;
    assert_eq!(inaccessible.status(), StatusCode::NOT_FOUND);
    for path in [
        "/api/messages/msg_alice_spam_1",
        "/api/messages/msg_alice_spam_1/authentication",
        "/api/messages/msg_alice_spam_1/thread",
        "/api/messages/navigation?id=msg_alice_spam_1&view=spam",
        "/api/messages/counts?mailbox_id=mb_alice",
    ] {
        let response = app.get(path, &[("cookie", &bob_cookie)]).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "IDOR GET {path}");
    }
    let folder_idor = app
        .put_json(
            &format!("/api/folders/{folder_id}"),
            &serde_json::json!({"name": "Taken Over"}),
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(folder_idor.status(), StatusCode::NOT_FOUND);
    let folder_create_idor = app
        .post_json(
            "/api/folders",
            &serde_json::json!({"mailbox_id": "mb_alice", "name": "Unauthorized"}),
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(folder_create_idor.status(), StatusCode::NOT_FOUND);
    let folder_delete_idor = app
        .delete(
            &format!("/api/folders/{folder_id}"),
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(folder_delete_idor.status(), StatusCode::NOT_FOUND);
    let reorder_idor = app
        .post_json(
            "/api/folders/reorder",
            &serde_json::json!({"mailbox_id": "mb_alice", "ids": []}),
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(reorder_idor.status(), StatusCode::NOT_FOUND);
    for (path, body) in [
        (
            "/api/messages/bulk",
            serde_json::json!({"ids": ["msg_alice_1"], "action": "trash"}),
        ),
        (
            "/api/messages/msg_alice_1/snooze",
            serde_json::json!({"until": 1_764_672_000}),
        ),
        (
            "/api/messages/msg_alice_1/read",
            serde_json::json!({"is_read": true}),
        ),
        (
            "/api/messages/msg_alice_1/star",
            serde_json::json!({"is_starred": true}),
        ),
        (
            "/api/messages/msg_alice_1/move",
            serde_json::json!({"folder": "trash"}),
        ),
    ] {
        let response = app
            .post_json(
                path,
                &body,
                &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
            )
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "IDOR POST {path}");
    }
    assert_eq!(
        app.delete(
            "/api/messages/msg_alice_1/snooze",
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")]
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let empty_foreign_trash = app
        .post_json(
            "/api/messages/empty",
            &serde_json::json!({"view": "trash", "mailbox_id": "mb_bob"}),
            &alice_headers,
        )
        .await;
    assert_eq!(empty_foreign_trash.status(), StatusCode::NOT_FOUND);
    let bob_empty_alice_trash = app
        .post_json(
            "/api/messages/empty",
            &serde_json::json!({"view": "trash", "mailbox_id": "mb_alice"}),
            &[("cookie", &bob_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(bob_empty_alice_trash.status(), StatusCode::NOT_FOUND);
    let empty_trash = app
        .post_json(
            "/api/messages/empty",
            &serde_json::json!({"view": "trash"}),
            &alice_headers,
        )
        .await;
    let emptied_trash: Value = serde_json::from_slice(empty_trash.body()).unwrap_or_default();
    assert_eq!(emptied_trash["deleted"], 1);
    let trash_with_attachment = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_alice_1"], "action": "trash"}),
            &alice_headers,
        )
        .await;
    assert_eq!(trash_with_attachment.status(), StatusCode::OK);
    let empty_trash = app
        .post_json(
            "/api/messages/empty",
            &serde_json::json!({"view": "trash"}),
            &alice_headers,
        )
        .await;
    let emptied_trash: Value = serde_json::from_slice(empty_trash.body()).unwrap_or_default();
    assert_eq!(emptied_trash["deleted"], 1);
    assert!(
        store
            .get("attachments/mb_alice/msg_alice_1/checklist.txt")
            .await?
            .is_none()
    );
    assert_eq!(
        app.delete(&format!("/api/folders/{folder_id}"), &alice_headers)
            .await
            .status(),
        StatusCode::OK
    );

    let bulk_spam = app
        .post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids": ["msg_nav_newest"], "action": "spam"}),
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
    assert!(
        store
            .get("seed/original/msg_alice_spam_1.eml")
            .await?
            .is_none()
    );
    let bob_cookie = login(&app, DEMO_BOB_EMAIL).await;
    let bob_counts = app
        .get(
            "/api/messages/counts?mailbox_id=mb_bob",
            &[("cookie", &bob_cookie)],
        )
        .await;
    let bob_counts: Value = serde_json::from_slice(bob_counts.body()).unwrap_or_default();
    assert_eq!(bob_counts["trash"], 1);
    Ok(())
}
