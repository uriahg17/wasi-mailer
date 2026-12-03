//! Admin general settings authorization, audit, and mail policy coverage.

#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, run_migrations};
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::queue::{MemoryQueue, QueueOutcome};
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::{MemoryObjectStore, ObjectStore};
use wasi_forge::testing::TestApp;
use wasi_mailer::inbound::{InboundJob, process_inbound_job};
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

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
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    (
        TestApp::new(build_router(state).expect("router")),
        db,
        store,
    )
}

async fn login(app: &TestApp, email: &str) -> String {
    login_with_password(app, email, DEMO_PASSWORD).await
}

#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn login_with_password(app: &TestApp, email: &str, password: &str) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": email, "password": password}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).expect("session cookie")
}

async fn step_up(app: &TestApp, cookie: &str, origin: &str) {
    let response = app
        .post_json(
            "/api/auth/step-up",
            &serde_json::json!({"password": DEMO_PASSWORD}),
            &[("cookie", cookie), ("origin", origin)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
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
        "application/x-mailer-blocked"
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

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn webhook_admin_crud_ping_retry_and_audit_are_admin_only() {
    let (app, db, _) = setup().await;
    let admin = login(&app, DEMO_ALICE_EMAIL).await;
    let member = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/webhooks", &[("cookie", &member)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let input = serde_json::json!({
        "name":"Local integration hook",
        "target_url":"http://127.0.0.1:1/hook",
        "events":["message.received"]
    });
    assert_eq!(
        app.post_json(
            "/api/admin/webhooks",
            &input,
            &[("cookie", &member), ("origin", origin)]
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let created = app
        .post_json(
            "/api/admin/webhooks",
            &input,
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(created.body()).expect("webhook creation response");
    let id = created["id"].as_str().expect("webhook ID");
    assert!(
        created["secret"]
            .as_str()
            .is_some_and(|secret| secret.starts_with("wsec_"))
    );
    let listed = app.get("/api/admin/webhooks", &[("cookie", &admin)]).await;
    let listed: serde_json::Value =
        serde_json::from_slice(listed.body()).expect("webhook list response");
    assert_eq!(listed["webhooks"][0]["id"], id);
    assert!(listed["webhooks"][0].get("secret").is_none());

    let ping = app
        .request(
            Method::POST,
            &format!("/api/admin/webhooks/{id}/test"),
            &[("cookie", &admin), ("origin", origin)],
            Bytes::new(),
        )
        .await;
    assert_eq!(ping.status(), StatusCode::OK);
    let deliveries = app
        .get(
            &format!("/api/admin/webhooks/{id}/deliveries"),
            &[("cookie", &admin)],
        )
        .await;
    let deliveries: serde_json::Value =
        serde_json::from_slice(deliveries.body()).expect("delivery list response");
    let delivery_id = deliveries["deliveries"][0]["id"]
        .as_str()
        .expect("delivery ID");
    assert_eq!(deliveries["deliveries"][0]["event"], "ping");
    assert_eq!(deliveries["deliveries"][0]["attempts"], 1);

    let retried = app
        .request(
            Method::POST,
            &format!("/api/admin/webhooks/deliveries/{delivery_id}/retry"),
            &[("cookie", &admin), ("origin", origin)],
            Bytes::new(),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let updated = app
        .put_json(
            &format!("/api/admin/webhooks/{id}"),
            &serde_json::json!({
                "name":"Paused hook",
                "target_url":"http://127.0.0.1:1/hook",
                "events":["message.received"],
                "enabled":false
            }),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let deleted = app
        .delete(
            &format!("/api/admin/webhooks/{id}"),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
    let audit_count = db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action IN ('admin.webhook.create', 'admin.webhook.test', 'admin.webhook.retry', 'admin.webhook.update', 'admin.webhook.delete')",
            &[],
        )
        .await
        .expect("webhook audit query")
        .expect("webhook audit count")
        .i64("count")
        .expect("webhook audit count value");
    assert_eq!(audit_count, 5);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn admin_api_keys_enforce_scopes_update_last_used_and_revoke() {
    let (app, db, _) = setup().await;
    let admin = login(&app, DEMO_ALICE_EMAIL).await;
    let member = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    let input = serde_json::json!({
        "name":"Read accounts",
        "scopes":["accounts"]
    });
    step_up(&app, &member, origin).await;
    assert_eq!(
        app.post_json(
            "/api/admin/api-keys",
            &input,
            &[("cookie", &member), ("origin", origin)]
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    step_up(&app, &admin, origin).await;
    let created = app
        .post_json(
            "/api/admin/api-keys",
            &input,
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(created.body()).expect("admin API key response");
    let id = created["id"].as_str().expect("admin key ID");
    let token = created["token"]
        .as_str()
        .expect("admin key token")
        .to_owned();
    assert!(token.starts_with("ak_"));
    let bearer = format!("Bearer {token}");
    assert_eq!(
        app.get("/api/admin/users", &[("authorization", &bearer)])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/admin/mailboxes", &[("authorization", &bearer)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let last_used = db
        .query_one(
            "SELECT last_used_at FROM admin_api_keys WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("admin API key last-used query")
        .expect("admin API key last-used row")
        .opt_i64("last_used_at")
        .expect("last-used timestamp");
    assert_eq!(last_used, Some(1_764_700_000));
    let listed = app.get("/api/admin/api-keys", &[("cookie", &admin)]).await;
    let listed: serde_json::Value =
        serde_json::from_slice(listed.body()).expect("admin API key list");
    assert_eq!(listed["keys"][0]["id"], id);
    assert!(listed["keys"][0].get("token").is_none());
    let revoked = app
        .delete(
            &format!("/api/admin/api-keys/{id}"),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::OK);
    assert_eq!(
        app.get("/api/admin/users", &[("authorization", &bearer)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let audit_count = db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action IN ('admin.api_key.create', 'admin.api_key.revoke')",
            &[],
        )
        .await
        .expect("API key audit query")
        .expect("API key audit row")
        .i64("count")
        .expect("API key audit count");
    assert_eq!(audit_count, 2);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn backup_settings_lifecycle_dry_run_restore_and_schedule() {
    let (app, db, store) = setup().await;
    let admin = login(&app, DEMO_ALICE_EMAIL).await;
    let member = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/backups/settings", &[("cookie", &member)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let settings = app
        .get("/api/admin/backups/settings", &[("cookie", &admin)])
        .await;
    let settings: serde_json::Value =
        serde_json::from_slice(settings.body()).expect("default backup settings");
    assert_eq!(settings["enabled"], false);
    assert_eq!(settings["daily"], true);
    let saved = app
        .put_json(
            "/api/admin/backups/settings",
            &serde_json::json!({ "enabled":true, "daily":true, "retention_days":2 }),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let created = app
        .request(
            http::Method::POST,
            "/api/admin/backups",
            &[("cookie", &admin), ("origin", origin)],
            Bytes::new(),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: wasi_mailer::backup::BackupJob =
        serde_json::from_slice(created.body()).expect("created backup job");
    assert!(created.storage_key.starts_with("backups/"));
    let object = store
        .get(&created.storage_key)
        .await
        .expect("backup object lookup")
        .expect("backup object");
    let document: wasi_mailer::backup::BackupDocument =
        serde_json::from_slice(&object.bytes).expect("backup document");
    let preview = app
        .post_json(
            "/api/admin/backups/restore/dry-run",
            &document,
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview: serde_json::Value =
        serde_json::from_slice(preview.body()).expect("backup dry run");
    assert!(preview["tables"]["users"].as_u64().unwrap_or(0) >= 2);
    assert!(preview["total_rows"].as_u64().unwrap_or(0) > 0);
    step_up(&app, &admin, origin).await;
    let rejected = app
        .post_json(
            "/api/admin/backups/restore",
            &serde_json::json!({ "document":document, "confirm":false }),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let document: wasi_mailer::backup::BackupDocument =
        serde_json::from_slice(&object.bytes).expect("backup document reload");
    let restored = app
        .post_json(
            "/api/admin/backups/restore",
            &serde_json::json!({ "document":document, "confirm":true }),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let downloaded = app
        .get(
            &format!("/api/admin/backups/{}/download", created.id),
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(downloaded.body(), object.bytes.as_ref());
    let second = wasi_mailer::backup::run_scheduled_backup(
        db.as_ref(),
        store.as_ref(),
        1_764_700_000 + 86_400,
    )
    .await
    .expect("scheduled backup result");
    assert!(second.is_some());
    let same_day = wasi_mailer::backup::run_scheduled_backup(
        db.as_ref(),
        store.as_ref(),
        1_764_700_000 + 86_401,
    )
    .await
    .expect("duplicate scheduled run");
    assert!(same_day.is_none());
    let listed = app.get("/api/admin/backups", &[("cookie", &admin)]).await;
    let listed: serde_json::Value = serde_json::from_slice(listed.body()).expect("backup list");
    assert_eq!(listed["backups"].as_array().map(Vec::len), Some(2));
    let deleted = app
        .delete(
            &format!("/api/admin/backups/{}", created.id),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(
        store
            .get(&created.storage_key)
            .await
            .expect("backup deletion lookup")
            .is_none()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn activity_audit_ai_usage_overview_and_migrations_are_admin_only() {
    let (app, db, _) = setup().await;
    let admin = login(&app, DEMO_ALICE_EMAIL).await;
    let member = login(&app, DEMO_BOB_EMAIL).await;
    for path in [
        "/api/admin/activity",
        "/api/admin/audit-logs",
        "/api/admin/ai-usage",
        "/api/admin/migrations/pending",
    ] {
        assert_eq!(
            app.get(path, &[("cookie", &member)]).await.status(),
            StatusCode::FORBIDDEN,
            "{path} should be admin-only"
        );
    }
    assert_eq!(
        app.request(
            Method::POST,
            "/api/admin/migrations/apply",
            &[("cookie", &member), ("origin", "http://localhost:8787")],
            Bytes::new(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let settings = app
        .put_json(
            "/api/admin/general",
            &serde_json::json!({
                "workspace_name":"Activity test",
                "app_url":"http://localhost:8787",
                "signup_mode":"invite",
                "trash_retention_days":30,
                "max_message_size_mb":25,
                "blocked_attachment_extensions":[],
                "default_timezone":"UTC"
            }),
            &[
                ("cookie", &admin),
                ("origin", "http://localhost:8787"),
                ("cf-connecting-ip", "192.0.2.44"),
            ],
        )
        .await;
    assert_eq!(settings.status(), StatusCode::OK);
    let activity = app
        .get(
            "/api/admin/activity?kind=audit&from=2025-01-01&to=2025-12-31",
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(activity.status(), StatusCode::OK);
    let activity: serde_json::Value =
        serde_json::from_slice(activity.body()).expect("activity response");
    assert!(
        activity["items"]
            .as_array()
            .expect("activity items")
            .iter()
            .any(|item| item["summary"] == "admin.general.update")
    );
    let audit = app
        .get(
            "/api/admin/audit-logs?action=admin.general.update&from=2025-01-01",
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(audit.status(), StatusCode::OK);
    let audit: serde_json::Value =
        serde_json::from_slice(audit.body()).expect("audit log response");
    assert_eq!(audit["items"][0]["actor"], DEMO_ALICE_EMAIL);
    assert_eq!(audit["items"][0]["ip"], "192.0.2.44");
    let usage = app.get("/api/admin/ai-usage", &[("cookie", &admin)]).await;
    let usage: serde_json::Value = serde_json::from_slice(usage.body()).expect("AI usage response");
    assert_eq!(usage["totals"]["requests"], 0);
    assert_eq!(usage["groups"].as_array().map(Vec::len), Some(0));
    let overview = app.get("/admin", &[("cookie", &admin)]).await;
    let overview = String::from_utf8_lossy(overview.body());
    assert!(overview.contains("System health"));
    assert!(overview.contains("Mail transport by domain"));
    assert!(overview.contains("Pending migrations"));
    let pending = app
        .get("/api/admin/migrations/pending", &[("cookie", &admin)])
        .await;
    let pending: serde_json::Value =
        serde_json::from_slice(pending.body()).expect("pending migration response");
    assert_eq!(pending["count"], 0);
    let apply = app
        .request(
            Method::POST,
            "/api/admin/migrations/apply",
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
            Bytes::new(),
        )
        .await;
    assert_eq!(apply.status(), StatusCode::OK);
    let migration_audit = db
        .query_one(
            "SELECT action FROM audit_logs WHERE action = 'admin.migrations.apply'",
            &[],
        )
        .await
        .expect("migration audit query")
        .expect("migration audit event");
    assert_eq!(
        migration_audit.text("action").expect("migration action"),
        "admin.migrations.apply"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn account_admin_lifecycle_is_scoped_audited_and_seeds_timezone() {
    let (app, db, _) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/accounts", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/admin/accounts/usr_bob", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.put_json(
            "/api/admin/accounts/usr_bob/profile",
            &serde_json::json!({"display_name":"Bob","email":"bob@example.test","role":"member"}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post_json(
            "/api/admin/accounts/primary",
            &serde_json::json!({"user_id":"usr_alice"}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let accounts_page = app.get("/accounts", &[("cookie", &alice)]).await;
    assert_eq!(accounts_page.status(), StatusCode::OK);
    let accounts_html = String::from_utf8_lossy(accounts_page.body());
    assert!(
        accounts_html.contains("admin-account-pill primary-account\">Primary</span>"),
        "initial server-rendered account table should retain the Primary badge"
    );
    assert!(
        !accounts_html.contains("<th>Primary</th>"),
        "Primary should be displayed next to the name, not in its own column"
    );
    let settings = serde_json::json!({
        "workspace_name":"Example Mail", "app_url":"https://mail.example.test",
        "signup_mode":"closed", "trash_retention_days":14,
        "max_message_size_mb":25, "blocked_attachment_extensions":[],
        "default_timezone":"Europe/Paris"
    });
    assert_eq!(
        app.put_json(
            "/api/admin/general",
            &settings,
            &[("cookie", &alice), ("origin", origin)]
        )
        .await
        .status(),
        StatusCode::OK
    );
    let created = app
        .post_json(
            "/api/admin/users",
            &serde_json::json!({
                "email":"temporary-admin@example.test",
                "display_name":"Temporary Admin",
                "role":"admin",
                "password":"demo-password-123",
                "domain_id":"dom_demo"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body: serde_json::Value =
        serde_json::from_slice(created.body()).expect("created account response");
    let id = created_body["user"]["id"].as_str().expect("user id");
    let mailbox_id = created_body["mailbox_id"].as_str().expect("mailbox id");
    let prefs = db
        .query_one(
            "SELECT prefs_json FROM user_preferences WHERE user_id = ?",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("preferences query")
        .expect("seeded preferences");
    let prefs: serde_json::Value =
        serde_json::from_str(&prefs.text("prefs_json").expect("preference json"))
            .expect("valid preference JSON");
    assert_eq!(prefs["time_zone"], "Europe/Paris");

    let detail = app
        .get(&format!("/api/admin/accounts/{id}"), &[("cookie", &alice)])
        .await;
    assert_eq!(detail.status(), StatusCode::OK);
    for suffix in ["", "/mailboxes", "/password", "/permissions"] {
        let page = app
            .get(&format!("/accounts/{id}{suffix}"), &[("cookie", &alice)])
            .await;
        assert_eq!(page.status(), StatusCode::OK, "account page {suffix}");
    }

    let profile = app
        .put_json(
            &format!("/api/admin/accounts/{id}/profile"),
            &serde_json::json!({
                "display_name":"Temporary Admin Updated",
                "email":"temporary-admin@example.test",
                "role":"admin"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(profile.status(), StatusCode::OK);
    let grant = app
        .post_json(
            &format!("/api/admin/accounts/{id}/mailboxes"),
            &serde_json::json!({"mailbox_id":"mb_team","permission":"read_only"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(grant.status(), StatusCode::OK);
    let access = app
        .get(
            &format!("/api/admin/accounts/{id}/mailboxes"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(access.status(), StatusCode::OK);
    let access: serde_json::Value = serde_json::from_slice(access.body()).expect("mailbox access");
    assert!(
        access["mailboxes"]
            .as_array()
            .expect("mailbox list")
            .iter()
            .any(|mailbox| mailbox["id"] == "mb_team" && mailbox["permission"] == "read_only")
    );
    let revoke = app
        .delete(
            &format!("/api/admin/accounts/{id}/mailboxes/mb_team"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(revoke.status(), StatusCode::OK);

    let permissions = app
        .put_json(
            &format!("/api/admin/accounts/{id}/permissions"),
            &serde_json::json!({"permissions":["manage_mailboxes","manage_routing"]}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(permissions.status(), StatusCode::OK);
    let temporary_session = login(&app, "temporary-admin@example.test").await;
    let password = app
        .put_json(
            &format!("/api/admin/accounts/{id}/password"),
            &serde_json::json!({"password":"temporary-password-456"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(password.status(), StatusCode::OK);
    assert!(
        db.query_one(
            "SELECT id FROM sessions WHERE user_id = ?",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("session query")
        .is_none()
    );
    assert_eq!(
        app.get("/api/auth/me", &[("cookie", &temporary_session)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let transfer = app
        .post_json(
            "/api/admin/accounts/primary",
            &serde_json::json!({"user_id":id}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(transfer.status(), StatusCode::OK);
    assert_eq!(
        app.post_json(
            "/api/admin/accounts/primary",
            &serde_json::json!({"user_id":"usr_alice"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN,
        "a non-primary administrator cannot transfer ownership"
    );
    let new_primary = login_with_password(
        &app,
        "temporary-admin@example.test",
        "temporary-password-456",
    )
    .await;
    let transfer_back = app
        .post_json(
            "/api/admin/accounts/primary",
            &serde_json::json!({"user_id":"usr_alice"}),
            &[("cookie", &new_primary), ("origin", origin)],
        )
        .await;
    assert_eq!(transfer_back.status(), StatusCode::OK);
    for role in ["member", "admin"] {
        let role_update = app
            .put_json(
                &format!("/api/admin/accounts/{id}/profile"),
                &serde_json::json!({
                    "display_name":"Temporary Admin Updated",
                    "email":"temporary-admin@example.test",
                    "role":role
                }),
                &[("cookie", &alice), ("origin", origin)],
            )
            .await;
        assert_eq!(role_update.status(), StatusCode::OK);
    }

    let disable = app
        .put_json(
            &format!("/api/admin/accounts/{id}/status"),
            &serde_json::json!({"disabled":true}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(disable.status(), StatusCode::OK);
    let enable = app
        .put_json(
            &format!("/api/admin/accounts/{id}/status"),
            &serde_json::json!({"disabled":false}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(enable.status(), StatusCode::OK);
    let delete = app
        .delete(
            &format!("/api/admin/accounts/{id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(delete.status(), StatusCode::OK);
    assert_eq!(
        app.post_json(
            "/api/admin/mailboxes/mb_team/access",
            &serde_json::json!({"user_id":id,"permission":"read_only"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "deleted accounts cannot receive new mailbox grants"
    );
    assert_eq!(
        app.post_json(
            "/api/auth/login",
            &serde_json::json!({"email":"temporary-admin@example.test","password":"temporary-password-456"}),
            &[],
        ).await.status(),
        StatusCode::UNAUTHORIZED,
        "soft-deleted users cannot log in"
    );
    let restore = app
        .post_json(
            &format!("/api/admin/accounts/{id}/restore"),
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(restore.status(), StatusCode::OK);
    assert!(!mailbox_id.is_empty());
    let audits = db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action LIKE 'admin.account.%'",
            &[],
        )
        .await
        .expect("audit count")
        .expect("audit aggregate");
    assert!(audits.i64("count").expect("audit count") >= 8);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn mailbox_admin_requires_typed_delete_and_audits_mutations() {
    let (app, db, _) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/mailboxes", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post_json(
            "/api/admin/mailboxes",
            &serde_json::json!({
                "local_part":"ops",
                "domain_id":"dom_demo",
                "owner_id":"usr_alice",
                "display_name":"Operations"
            }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/admin/mailboxes/mb_alice", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post_json(
            "/api/admin/mailboxes/mb_alice/aliases",
            &serde_json::json!({"address":"other@example.test"}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.put_json(
            "/api/admin/mailboxes/mb_alice/catch-all",
            &serde_json::json!({"enabled":true}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let created = app
        .post_json(
            "/api/admin/mailboxes",
            &serde_json::json!({
                "local_part":"ops",
                "domain_id":"dom_demo",
                "owner_id":"usr_alice",
                "display_name":"Operations"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(created.body()).expect("mailbox response");
    let id = created["id"].as_str().expect("mailbox id");
    assert_eq!(created["address"], "ops@example.test");
    let initial_folders = db
        .query_one(
            "SELECT COUNT(*) AS count FROM folders WHERE mailbox_id = ? AND slug = 'inbox'",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("new mailbox folder query")
        .expect("folder count");
    assert_eq!(initial_folders.i64("count").expect("folder count"), 1);
    assert_eq!(
        app.post_json(
            "/api/admin/mailboxes",
            &serde_json::json!({
                "local_part":"OPS",
                "domain_id":"dom_demo",
                "owner_id":"usr_alice",
                "display_name":"Duplicate Operations"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        app.get("/mailboxes", &[("cookie", &alice)]).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get(&format!("/mailboxes/{id}"), &[("cookie", &alice)])
            .await
            .status(),
        StatusCode::OK
    );
    let alias = app
        .post_json(
            &format!("/api/admin/mailboxes/{id}/aliases"),
            &serde_json::json!({"address":"operations@example.test","display_name":"Operations Alias"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(alias.status(), StatusCode::OK);
    let alias: serde_json::Value = serde_json::from_slice(alias.body()).expect("alias response");
    let alias_id = alias["id"].as_str().expect("alias id");
    assert_eq!(
        app.post_json(
            &format!("/api/admin/mailboxes/{id}/aliases"),
            &serde_json::json!({"address":"OPERATIONS@example.test","display_name":"Duplicate Alias"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let acl = app
        .post_json(
            &format!("/api/admin/mailboxes/{id}/access"),
            &serde_json::json!({"user_id":"usr_bob","permission":"read_only"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(acl.status(), StatusCode::OK);
    let catch_all = app
        .put_json(
            &format!("/api/admin/mailboxes/{id}/catch-all"),
            &serde_json::json!({"enabled":true}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(catch_all.status(), StatusCode::OK);
    let detail = app
        .get(&format!("/api/admin/mailboxes/{id}"), &[("cookie", &alice)])
        .await;
    let detail: serde_json::Value = serde_json::from_slice(detail.body()).expect("mailbox detail");
    assert_eq!(detail["mailbox"]["catch_all"], true);
    assert_eq!(detail["mailbox"]["is_shared"], true);
    assert_eq!(detail["aliases"][0]["address"], "operations@example.test");
    assert!(
        detail["members"]
            .as_array()
            .expect("members")
            .iter()
            .any(|member| member["user_id"] == "usr_bob")
    );
    let revoke_acl = app
        .delete(
            &format!("/api/admin/mailboxes/{id}/access/usr_bob"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(revoke_acl.status(), StatusCode::OK);
    let sharing = db
        .query_one(
            "SELECT is_shared FROM mailboxes WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("mailbox sharing query")
        .expect("mailbox sharing row");
    assert!(!sharing.bool("is_shared").expect("shared flag"));

    let alias_delete = app
        .delete(
            &format!("/api/admin/mailboxes/{id}/aliases/{alias_id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(alias_delete.status(), StatusCode::OK);
    let missing_confirmation = app
        .delete(
            &format!("/api/admin/mailboxes/{id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(
        missing_confirmation.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(
        db.query_one(
            "SELECT id FROM mailboxes WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(id)],
        )
        .await
        .expect("mailbox query")
        .is_some()
    );
    let mismatch = app
        .request(
            Method::DELETE,
            &format!("/api/admin/mailboxes/{id}"),
            &[
                ("cookie", &alice),
                ("origin", origin),
                ("content-type", "application/json"),
            ],
            Bytes::from_static(br#"{"confirm_address":"wrong@example.test"}"#),
        )
        .await;
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let request_body = serde_json::to_vec(&serde_json::json!({
        "confirm_address":"ops@example.test"
    }))
    .expect("delete body");
    let delete = app
        .request(
            Method::DELETE,
            &format!("/api/admin/mailboxes/{id}"),
            &[
                ("cookie", &alice),
                ("origin", origin),
                ("content-type", "application/json"),
            ],
            Bytes::from(request_body),
        )
        .await;
    assert_eq!(delete.status(), StatusCode::OK);
    let audit = db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action LIKE 'admin.mailbox.%'",
            &[],
        )
        .await
        .expect("mailbox audit")
        .expect("audit aggregate");
    assert!(audit.i64("count").expect("audit count") >= 4);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn routing_reject_exact_alias_and_catch_all_phases_are_ordered() {
    let (app, db, store) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    let forbidden = app
        .post_json(
            "/api/admin/routing/test",
            &serde_json::json!({"from":"sender@external.test","to":"alice@example.test"}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        app.get(
            "/api/admin/routing/rules?domain_id=dom_demo",
            &[("cookie", &bob)]
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/routing", &[("cookie", &alice)]).await.status(),
        StatusCode::OK
    );

    let alias = app
        .post_json(
            "/api/admin/mailboxes/mb_bob/aliases",
            &serde_json::json!({"address":"bob-route@example.test","display_name":"Bob Route"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(alias.status(), StatusCode::OK);
    let catch_all = app
        .put_json(
            "/api/admin/mailboxes/mb_team/catch-all",
            &serde_json::json!({"enabled":true}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(catch_all.status(), StatusCode::OK);

    let reject_oldest = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"reject", "match_field":"recipient",
                "match_value":"*", "action":"reject", "priority":50, "enabled":true
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(reject_oldest.status(), StatusCode::OK);
    let reject_newer = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"reject", "match_field":"recipient",
                "match_value":"alice@example.test", "action":"reject", "priority":50, "enabled":true
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(reject_newer.status(), StatusCode::OK);
    let reject_newer: serde_json::Value =
        serde_json::from_slice(reject_newer.body()).expect("routing rule");
    let oldest_rule: serde_json::Value =
        serde_json::from_slice(reject_oldest.body()).expect("routing rule");
    let reject_high_priority = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"reject", "match_field":"sender",
                "match_value":"sender@external.test", "action":"reject", "priority":75, "enabled":true
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(reject_high_priority.status(), StatusCode::OK);
    let reject_high_priority: serde_json::Value =
        serde_json::from_slice(reject_high_priority.body()).expect("routing rule");

    let add_forward = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"fallback", "match_field":"recipient",
                "match_value":"forward@example.test", "action":"forward",
                "action_value":"external@destination.test", "priority":100
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(add_forward.status(), StatusCode::OK);
    let add_store = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"fallback", "match_field":"recipient",
                "match_value":"store@example.test", "action":"store",
                "mailbox_id":"mb_bob", "priority":90
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(add_store.status(), StatusCode::OK);

    // These recipients deliberately match reject rules, so remove those after checking rule ordering below.
    let check_reject = app
        .post_json(
            "/api/admin/routing/test",
            &serde_json::json!({"from":"sender@external.test","to":"alice@example.test"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(check_reject.status(), StatusCode::OK);
    let check_reject: serde_json::Value =
        serde_json::from_slice(check_reject.body()).expect("routing test response");
    assert_eq!(check_reject["decision"], "reject");
    assert_eq!(check_reject["matched_rule"], reject_high_priority["id"]);
    assert_ne!(check_reject["matched_rule"], oldest_rule["id"]);
    assert_eq!(
        app.delete(
            &format!(
                "/api/admin/routing/rules/{}",
                reject_high_priority["id"].as_str().expect("rule id")
            ),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::OK
    );
    let check_oldest = app
        .post_json(
            "/api/admin/routing/test",
            &serde_json::json!({"from":"sender@external.test","to":"alice@example.test"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    let check_oldest: serde_json::Value =
        serde_json::from_slice(check_oldest.body()).expect("routing test response");
    assert_eq!(check_oldest["matched_rule"], oldest_rule["id"]);
    assert_ne!(check_oldest["matched_rule"], reject_newer["id"]);

    for rule_id in [
        oldest_rule["id"].as_str().expect("rule id"),
        reject_newer["id"].as_str().expect("rule id"),
    ] {
        assert_eq!(
            app.delete(
                &format!("/api/admin/routing/rules/{rule_id}"),
                &[("cookie", &alice), ("origin", origin)],
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    let route_app = &app;
    let route_cookie = alice.as_str();
    let route_origin = origin;
    let route_test = |to: &'static str| async move {
        route_app
            .post_json(
                "/api/admin/routing/test",
                &serde_json::json!({"from":"sender@external.test","to":to}),
                &[("cookie", route_cookie), ("origin", route_origin)],
            )
            .await
    };
    let exact = route_test("alice@example.test").await;
    let exact: serde_json::Value = serde_json::from_slice(exact.body()).expect("exact route");
    assert_eq!(exact["decision"], "deliver");
    assert_eq!(exact["mailbox_id"], "mb_alice");
    assert_eq!(exact["matched_by"], "mailbox");
    let alias = route_test("bob-route@example.test").await;
    let alias: serde_json::Value = serde_json::from_slice(alias.body()).expect("alias route");
    assert_eq!(alias["decision"], "deliver");
    assert_eq!(alias["mailbox_id"], "mb_bob");
    assert_eq!(alias["matched_by"], "alias");
    let catch_all = route_test("unmatched@example.test").await;
    let catch_all: serde_json::Value =
        serde_json::from_slice(catch_all.body()).expect("catch-all route");
    assert_eq!(catch_all["decision"], "deliver");
    assert_eq!(catch_all["mailbox_id"], "mb_team");
    assert_eq!(catch_all["matched_by"], "catch_all");
    let forward = route_test("forward@example.test").await;
    let forward: serde_json::Value = serde_json::from_slice(forward.body()).expect("forward route");
    assert_eq!(forward["decision"], "forward");
    assert_eq!(forward["forward_to"], "external@destination.test");
    let store_decision = route_test("store@example.test").await;
    let store_decision: serde_json::Value =
        serde_json::from_slice(store_decision.body()).expect("store route");
    assert_eq!(store_decision["decision"], "deliver");
    assert_eq!(store_decision["mailbox_id"], "mb_bob");
    assert_eq!(store_decision["matched_by"], "fallback_rule");

    for (key, recipient, expected_mailbox, message_id) in [
        (
            "route-exact",
            "alice@example.test",
            "mb_alice",
            "route-exact@example.test",
        ),
        (
            "route-alias",
            "bob-route@example.test",
            "mb_bob",
            "route-alias@example.test",
        ),
        (
            "route-catch-all",
            "unknown@example.test",
            "mb_team",
            "route-catch-all@example.test",
        ),
    ] {
        let raw = format!(
            "From: Sender <sender@external.test>\r\nTo: {recipient}\r\nSubject: Route integration\r\nMessage-ID: <{message_id}>\r\n\r\nbody\r\n"
        );
        let storage_key = format!("inbound/{key}.eml");
        store
            .put(&storage_key, Bytes::from(raw), Some("message/rfc822"))
            .await
            .expect("store inbound route fixture");
        let job = InboundJob {
            idempotency_key: key.to_owned(),
            envelope_from: "sender@external.test".to_owned(),
            envelope_to: recipient.to_owned(),
            raw_storage_key: storage_key,
            received_at: 1_764_700_100,
        };
        assert!(matches!(
            process_inbound_job(db.as_ref(), store.as_ref(), &job)
                .await
                .expect("process route fixture"),
            QueueOutcome::Ack
        ));
        let stored = db
            .query_one(
                "SELECT mailbox_id FROM messages WHERE rfc_message_id = ?",
                &[wasi_forge::db::SqlValue::from(format!("<{message_id}>"))],
            )
            .await
            .expect("inbound result query")
            .expect("routed message");
        assert_eq!(
            stored.text("mailbox_id").expect("mailbox id"),
            expected_mailbox
        );
    }
    let forward_raw = b"From: Sender <sender@external.test>\r\nTo: forward@example.test\r\nSubject: Forward intent\r\nMessage-ID: <forward-intent@example.test>\r\n\r\nbody\r\n";
    store
        .put(
            "inbound/forward-intent.eml",
            Bytes::from_static(forward_raw),
            Some("message/rfc822"),
        )
        .await
        .expect("store forward fixture");
    let forward_job = InboundJob {
        idempotency_key: "route-forward-intent".to_owned(),
        envelope_from: "sender@external.test".to_owned(),
        envelope_to: "forward@example.test".to_owned(),
        raw_storage_key: "inbound/forward-intent.eml".to_owned(),
        received_at: 1_764_700_101,
    };
    assert!(matches!(
        process_inbound_job(db.as_ref(), store.as_ref(), &forward_job)
            .await
            .expect("record forward intent"),
        QueueOutcome::Ack
    ));
    let event = db
        .query_one(
            "SELECT status, last_error FROM inbound_events WHERE idempotency_key = ?",
            &[wasi_forge::db::SqlValue::from("route-forward-intent")],
        )
        .await
        .expect("forward event query")
        .expect("forward event");
    assert_eq!(event.text("status").expect("status"), "forward_intent");
    assert!(
        event
            .text("last_error")
            .expect("forward intent")
            .contains("external@destination.test")
    );
    assert!(
        db.query_one(
            "SELECT id FROM messages WHERE rfc_message_id = '<forward-intent@example.test>'",
            &[],
        )
        .await
        .expect("forward message query")
        .is_none()
    );
    let reject_rule = app
        .post_json(
            "/api/admin/routing/rules",
            &serde_json::json!({
                "domain_id":"dom_demo", "phase":"reject", "match_field":"recipient",
                "match_value":"blocked@example.test", "action":"reject", "priority":200
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(reject_rule.status(), StatusCode::OK);
    let blocked_raw = b"From: Sender <sender@external.test>\r\nTo: blocked@example.test\r\nSubject: Rejected\r\nMessage-ID: <blocked-route@example.test>\r\n\r\nbody\r\n";
    store
        .put(
            "inbound/rejected-route.eml",
            Bytes::from_static(blocked_raw),
            Some("message/rfc822"),
        )
        .await
        .expect("store rejected fixture");
    let blocked_job = InboundJob {
        idempotency_key: "route-rejected-event".to_owned(),
        envelope_from: "sender@external.test".to_owned(),
        envelope_to: "blocked@example.test".to_owned(),
        raw_storage_key: "inbound/rejected-route.eml".to_owned(),
        received_at: 1_764_700_102,
    };
    assert!(matches!(
        process_inbound_job(db.as_ref(), store.as_ref(), &blocked_job)
            .await
            .expect("reject inbound"),
        QueueOutcome::Ack
    ));
    let rejected = db
        .query_one(
            "SELECT status FROM inbound_events WHERE idempotency_key = ?",
            &[wasi_forge::db::SqlValue::from("route-rejected-event")],
        )
        .await
        .expect("rejected event query")
        .expect("rejected event");
    assert_eq!(
        rejected.text("status").expect("rejected status"),
        "rejected"
    );
    let audits = db
        .query_one(
            "SELECT COUNT(*) AS count FROM audit_logs WHERE action LIKE 'admin.routing.rule.%'",
            &[],
        )
        .await
        .expect("routing audit count")
        .expect("routing audit aggregate");
    assert!(audits.i64("count").expect("routing audit count") >= 5);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "test fixture failures need contextual diagnostics"
)]
async fn spam_policy_lists_and_feedback_are_admin_controlled() {
    let (app, db, store) = setup().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    assert_eq!(
        app.get("/api/admin/spam-filter", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let settings = serde_json::json!({
        "threshold": 5.0,
        "reject_threshold": null,
        "analyzers": {
            "auth_results": true,
            "headers": true,
            "content": true,
            "sender_reputation": true,
            "bayesian": true
        }
    });
    assert_eq!(
        app.put_json(
            "/api/admin/spam-filter",
            &settings,
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::OK
    );
    let allow = app
        .post_json(
            "/api/admin/spam-filter/lists",
            &serde_json::json!({"kind":"allow_sender","pattern":"friend@spam.test"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(allow.status(), StatusCode::CREATED);
    let raw = b"From: Friend <friend@spam.test>\r\nTo: alice@example.test\r\nSubject: CLAIM YOUR PRIZE!!!\r\nDate: Wed, 02 Dec 2026 12:00:00 +0000\r\nMessage-ID: <spam-allow@example.test>\r\nAuthentication-Results: mx; spf=fail; dkim=fail; dmarc=fail\r\n\r\nAct now! Guaranteed winner! https://bit.ly/prize\r\n";
    store
        .put(
            "inbound/spam-allow.eml",
            Bytes::from_static(raw),
            Some("message/rfc822"),
        )
        .await
        .expect("store spam fixture");
    let job = InboundJob {
        idempotency_key: "spam-allow-event".to_owned(),
        envelope_from: "friend@spam.test".to_owned(),
        envelope_to: "alice@example.test".to_owned(),
        raw_storage_key: "inbound/spam-allow.eml".to_owned(),
        received_at: 1_764_700_200,
    };
    assert!(matches!(
        process_inbound_job(db.as_ref(), store.as_ref(), &job)
            .await
            .expect("score allowed message"),
        QueueOutcome::Ack
    ));
    let message = db
        .query_one(
            "SELECT id, folder_id, auth_results FROM messages WHERE rfc_message_id = '<spam-allow@example.test>'",
            &[],
        )
        .await
        .expect("spam message query")
        .expect("spam message");
    let folder = db
        .query_one(
            "SELECT slug FROM folders WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(
                message.text("folder_id").expect("folder id"),
            )],
        )
        .await
        .expect("folder query")
        .expect("folder");
    assert_eq!(folder.text("slug").expect("folder slug"), "inbox");
    let message_id = message.text("id").expect("message id");
    assert_eq!(
        app.post_json(
            "/api/messages/bulk",
            &serde_json::json!({"ids":[message_id.clone()],"action":"spam"}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await
        .status(),
        StatusCode::OK
    );
    let trained = db
        .query_one(
            "SELECT label FROM spam_training WHERE message_id = ?",
            &[wasi_forge::db::SqlValue::from(message_id.as_str())],
        )
        .await
        .expect("training query")
        .expect("training row");
    assert_eq!(trained.text("label").expect("training label"), "spam");
    let details = app
        .get(
            &format!("/api/messages/{message_id}/spam-details"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(details.status(), StatusCode::OK);
    let details: serde_json::Value = serde_json::from_slice(details.body()).expect("spam details");
    assert_eq!(details["spam"]["signals"][0]["code"], "allowlist");
}
