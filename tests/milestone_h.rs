//! Milestone H tests: 3-dialect migration parity, Drive vault, backup export/restore, MBOX import.

#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use http::{Method, StatusCode};
use serde_json::Value;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::access::UserRole;
use wasi_mailer::backup::{BackupDocument, restore_backup};
use wasi_mailer::repo::User;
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
        clock: Arc::new(FixedClock(1_764_730_000)),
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

#[test]
#[expect(
    clippy::expect_used,
    reason = "migration definitions are required for schema assertions"
)]
fn all_migrations_ship_sqlite_postgres_and_mysql_dialects() {
    assert_eq!(MIGRATIONS.len(), 33);
    assert_eq!(
        MIGRATIONS.last().map(|migration| migration.version),
        Some("0033")
    );
    for m in MIGRATIONS {
        assert!(
            !m.sqlite_sql.trim().is_empty(),
            "missing sqlite_sql on {}",
            m.version
        );
        assert!(
            m.postgres_sql.is_some_and(|s| !s.trim().is_empty()),
            "missing postgres_sql on {}",
            m.version
        );
        assert!(
            m.mysql_sql.is_some_and(|s| !s.trim().is_empty()),
            "missing mysql_sql on {}",
            m.version
        );
    }
    for auth_migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version == "0023")
    {
        for table in [
            "invites",
            "password_reset_tokens",
            "login_mfa_challenges",
            "auth_step_ups",
        ] {
            assert!(auth_migration.sqlite_sql.contains(table));
            assert!(
                auth_migration
                    .postgres_sql
                    .is_some_and(|sql| sql.contains(table))
            );
            assert!(
                auth_migration
                    .mysql_sql
                    .is_some_and(|sql| sql.contains(table))
            );
        }
    }
    let booking_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0029")
        .expect("booking events migration");
    for sql in [
        booking_migration.sqlite_sql,
        booking_migration.postgres_sql.expect("postgres"),
        booking_migration.mysql_sql.expect("mysql"),
    ] {
        assert!(sql.contains("booking_events"));
        assert!(sql.contains("availability"));
        assert!(sql.contains("duration_minutes"));
        assert!(sql.contains("buffer_minutes"));
    }
    let booking_slug_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0030")
        .expect("booking slug migration");
    for sql in [
        booking_slug_migration.sqlite_sql,
        booking_slug_migration.postgres_sql.expect("postgres"),
        booking_slug_migration.mysql_sql.expect("mysql"),
    ] {
        assert!(sql.contains("booking_slug"));
        assert!(sql.contains("idx_users_booking_slug_unique"));
    }
    let drive_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0031")
        .expect("drive migration");
    for sql in [
        drive_migration.sqlite_sql,
        drive_migration.postgres_sql.expect("postgres"),
        drive_migration.mysql_sql.expect("mysql"),
    ] {
        for table in [
            "drive_folders",
            "drive_permissions",
            "drive_public_shares",
            "drive_uploads",
            "drive_upload_parts",
        ] {
            assert!(sql.contains(table));
        }
    }
    let agent_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0032")
        .expect("agent migration");
    for sql in [
        agent_migration.sqlite_sql,
        agent_migration.postgres_sql.expect("postgres"),
        agent_migration.mysql_sql.expect("mysql"),
    ] {
        for table in [
            "mailbox_agent_settings",
            "agent_conversations",
            "agent_chat_messages",
            "agent_send_approvals",
            "agent_jobs",
            "ai_model_prices",
        ] {
            assert!(sql.contains(table));
        }
    }
    let attachment_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0033")
        .expect("attachment migration");
    for sql in [
        attachment_migration.sqlite_sql,
        attachment_migration.postgres_sql.expect("postgres"),
        attachment_migration.mysql_sql.expect("mysql"),
    ] {
        assert!(sql.contains("CREATE TABLE IF NOT EXISTS agent_chat_attachments"));
        assert!(sql.contains("idx_agent_chat_attachments_message"));
        assert!(sql.contains("idx_agent_chat_attachments_user_created"));
    }
    let templates_migration = MIGRATIONS
        .iter()
        .find(|migration| migration.version == "0024")
        .expect("email templates migration");
    for sql in [
        templates_migration.sqlite_sql,
        templates_migration.postgres_sql.expect("postgres"),
        templates_migration.mysql_sql.expect("mysql"),
    ] {
        assert!(sql.contains("email_templates"));
        assert!(sql.contains("body_html"));
        assert!(sql.contains("body_text"));
    }
}

#[tokio::test]
async fn drive_file_vault_crud_and_user_isolation() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    let uploaded = app
        .request(
            Method::POST,
            "/api/drive/files",
            &[
                ("cookie", &alice),
                ("origin", origin),
                ("x-filename", "roadmap.txt"),
                ("content-type", "text/plain"),
            ],
            Bytes::from_static(b"WASI Mailer milestone H drive payload"),
        )
        .await;
    assert_eq!(uploaded.status(), StatusCode::CREATED);
    let meta: Value = serde_json::from_slice(uploaded.body()).unwrap_or_default();
    let file_id = meta["id"].as_str().unwrap_or("").to_owned();

    // Alice downloads her file
    let dl = app
        .get(
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(dl.status(), StatusCode::OK);
    assert_eq!(dl.body().as_ref(), b"WASI Mailer milestone H drive payload");

    // Bob cannot download or delete Alice's file
    let bob_dl = app
        .get(&format!("/api/drive/files/{file_id}"), &[("cookie", &bob)])
        .await;
    assert_eq!(bob_dl.status(), StatusCode::NOT_FOUND);

    let bob_del = app
        .delete(
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

    // Alice deletes her file
    let alice_del = app
        .delete(
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(alice_del.status(), StatusCode::OK);
}

#[tokio::test]
async fn drive_folders_support_crud_and_reject_cross_user_and_cycle_moves() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    let root = app
        .post_json(
            "/api/drive/folders",
            &serde_json::json!({"name":"Projects"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(root.status(), StatusCode::CREATED);
    let root_id: Value = serde_json::from_slice(root.body())
        .ok()
        .unwrap_or_else(|| unreachable!());
    let root_id = root_id["id"].as_str().unwrap_or_else(|| unreachable!());
    let child = app
        .post_json(
            "/api/drive/folders",
            &serde_json::json!({"name":"Notes","parent_id":root_id}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(child.status(), StatusCode::CREATED);
    let child: Value = serde_json::from_slice(child.body())
        .ok()
        .unwrap_or_else(|| unreachable!());
    let child_id = child["id"].as_str().unwrap_or_else(|| unreachable!());
    let cycle = app
        .put_json(
            &format!("/api/drive/folders/{root_id}"),
            &serde_json::json!({"name":"Projects","parent_id":child_id}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(cycle.status(), StatusCode::BAD_REQUEST);
    let foreign = app
        .get(
            &format!("/api/drive/folders?parent_id={root_id}"),
            &[("cookie", &bob)],
        )
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    let deleted = app
        .delete(
            &format!("/api/drive/folders/{child_id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_backup_export_restore_and_mbox_import() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Non-admin Bob cannot export backup
    let bob_exp = app
        .get("/api/admin/backup/export", &[("cookie", &bob)])
        .await;
    assert_eq!(bob_exp.status(), StatusCode::FORBIDDEN);

    // Admin Alice exports backup
    let exp = app
        .get("/api/admin/backup/export", &[("cookie", &alice)])
        .await;
    assert_eq!(exp.status(), StatusCode::OK);
    let doc: BackupDocument = serde_json::from_slice(exp.body())
        .ok()
        .unwrap_or_else(|| unreachable!());
    assert!(!doc.users.is_empty());
    assert!(!doc.messages.is_empty());
    assert!(
        doc.additional_tables
            .iter()
            .any(|table| table.table == "api_keys")
    );
    assert!(
        doc.additional_tables
            .iter()
            .any(|table| table.table == "webhook_deliveries")
    );
    assert!(
        doc.additional_tables
            .iter()
            .any(|table| table.table == "invites")
    );

    // Restore into a completely fresh SQLite DB and verify round-trip
    let fresh_db = SqliteDatabase::in_memory()
        .ok()
        .unwrap_or_else(|| unreachable!());
    let _ = run_migrations(&fresh_db, MIGRATIONS).await;
    let admin_actor = User {
        id: "usr_alice".to_owned(),
        email: DEMO_ALICE_EMAIL.to_owned(),
        display_name: "Alice Chen".to_owned(),
        role: UserRole::Admin,
        disabled: false,
        is_primary: false,
    };
    let restored = restore_backup(&fresh_db, &admin_actor, &doc)
        .await
        .ok()
        .unwrap_or(0);
    assert!(restored >= doc.users.len() + doc.messages.len());

    // MBOX import: Bob (read_only on mb_team) -> 403
    let mbox = concat!(
        "From sender1@archive.test Mon Jan 01 00:00:00 2025\r\n",
        "From: Archive One <sender1@archive.test>\r\n",
        "To: alice@example.test\r\n",
        "Subject: Imported One\r\n",
        "\r\n",
        "First imported body\r\n",
        "From sender2@archive.test Mon Jan 02 00:00:00 2025\r\n",
        "From: Archive Two <sender2@archive.test>\r\n",
        "To: alice@example.test\r\n",
        "Subject: Imported Two\r\n",
        "\r\n",
        "Second imported body\r\n",
    );

    let bob_imp = app
        .request(
            Method::POST,
            "/api/mailboxes/mb_team/import/mbox",
            &[("cookie", &bob), ("origin", origin)],
            Bytes::from_static(mbox.as_bytes()),
        )
        .await;
    assert_eq!(bob_imp.status(), StatusCode::FORBIDDEN);

    // Alice imports 2 messages into mb_alice
    let alice_imp = app
        .request(
            Method::POST,
            "/api/mailboxes/mb_alice/import/mbox",
            &[("cookie", &alice), ("origin", origin)],
            Bytes::from_static(mbox.as_bytes()),
        )
        .await;
    assert_eq!(alice_imp.status(), StatusCode::OK);
    let imp_json: Value = serde_json::from_slice(alice_imp.body()).unwrap_or_default();
    assert_eq!(imp_json["imported"], 2);
}
