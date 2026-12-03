//! Settings route and session metadata integration coverage.

#![allow(missing_docs)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::StatusCode;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, SqlValue, run_migrations};
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::mfa::generate_totp;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct TestClock(Arc<AtomicI64>);

impl Clock for TestClock {
    fn now_unix(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

async fn setup() -> (TestApp, Arc<SqliteDatabase>, Arc<AtomicI64>) {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let migration_result = run_migrations(db.as_ref(), MIGRATIONS).await;
    assert!(migration_result.is_ok());
    let seed_result = seed_demo_data(db.as_ref(), store.as_ref()).await;
    assert!(seed_result.is_ok());
    let now = Arc::new(AtomicI64::new(1_764_671_000));
    let db_trait: Arc<dyn Database> = db.clone();
    let state = Arc::new(AppState {
        db: db_trait,
        store,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(TestClock(Arc::clone(&now))),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    (TestApp::new(router), db, now)
}

async fn login(app: &TestApp) -> String {
    login_as(app, DEMO_ALICE_EMAIL).await
}

async fn login_as(app: &TestApp, email: &str) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": email, "password": DEMO_PASSWORD}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).unwrap_or_default()
}

async fn step_up(app: &TestApp, cookie: &str, code: Option<&str>) {
    let mut input = serde_json::json!({"password": DEMO_PASSWORD});
    if let Some(code) = code {
        input["code"] = serde_json::json!(code);
    }
    let response = app
        .post_json(
            "/api/auth/step-up",
            &input,
            &[("cookie", cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn compose_from_mailbox_alias_sends_as_alias() {
    let (app, db, _) = setup().await;
    let cookie = login(&app).await;
    let created = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "address":"reply@example.test",
                "display_name":"Alice Replies"
            }),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let alias: serde_json::Value = serde_json::from_slice(created.body()).expect("alias response");
    let alias_id = alias["id"].as_str().expect("alias id");
    let compose = app.get("/compose", &[("cookie", &cookie)]).await;
    assert_eq!(compose.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(compose.body()).contains(&format!("alias:{alias_id}")));

    let body = format!(
        "mailbox_id=alias%3A{alias_id}&to=recipient%40example.test&subject=Alias+send&body_text=Hello"
    );
    let sent = app
        .request(
            http::Method::POST,
            "/compose",
            &[
                ("cookie", &cookie),
                ("origin", "http://localhost:8787"),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            bytes::Bytes::from(body),
        )
        .await;
    assert_eq!(sent.status(), StatusCode::SEE_OTHER);
    let archived = db
        .query_one(
            "SELECT sender_address FROM messages WHERE mailbox_id = 'mb_alice' AND subject = 'Alias send'",
            &[],
        )
        .await
        .expect("query sent message")
        .expect("sent message exists");
    assert_eq!(
        archived.text("sender_address").expect("sender"),
        "reply@example.test"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn settings_endpoints_enforce_user_ownership() {
    let (app, db, _) = setup().await;
    let alice = login_as(&app, DEMO_ALICE_EMAIL).await;
    let bob = login_as(&app, "bob@example.test").await;
    let origin = ("origin", "http://localhost:8787");

    let profile = app
        .put_json(
            "/api/settings/profile",
            &serde_json::json!({"user_id":"usr_bob","display_name":"Attempted takeover"}),
            &[("cookie", &alice), origin],
        )
        .await;
    assert_eq!(profile.status(), StatusCode::OK);
    let bob_name = db
        .query_one("SELECT display_name FROM users WHERE id = 'usr_bob'", &[])
        .await
        .expect("query Bob")
        .expect("Bob exists");
    assert_ne!(
        bob_name.text("display_name").expect("display name"),
        "Attempted takeover"
    );
    assert_eq!(
        app.get("/api/profile/avatar/usr_bob", &[("cookie", &alice)])
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    step_up(&app, &alice, None).await;
    let api_key = app
        .post_json(
            "/api/settings/api-keys",
            &serde_json::json!({"name":"Alice key","scopes":["messages:read"]}),
            &[("cookie", &alice), origin],
        )
        .await;
    let api_key: serde_json::Value = serde_json::from_slice(api_key.body()).expect("API key");
    let device = app
        .post_json(
            "/api/settings/app-passwords",
            &serde_json::json!({"label":"Alice device"}),
            &[("cookie", &alice), origin],
        )
        .await;
    let device: serde_json::Value = serde_json::from_slice(device.body()).expect("device key");
    let alias = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({"mailbox_id":"mb_alice","address":"alice-only@example.test"}),
            &[("cookie", &alice), origin],
        )
        .await;
    let alias: serde_json::Value = serde_json::from_slice(alias.body()).expect("alias");
    let session = db
        .query_one(
            "SELECT id FROM sessions WHERE user_id = 'usr_alice' ORDER BY created_at LIMIT 1",
            &[],
        )
        .await
        .expect("query Alice session")
        .expect("Alice session");

    for path in [
        format!(
            "/api/settings/api-keys/{}",
            api_key["id"].as_str().expect("key id")
        ),
        format!(
            "/api/settings/app-passwords/{}",
            device["id"].as_str().expect("device id")
        ),
        format!(
            "/api/settings/aliases/{}",
            alias["id"].as_str().expect("alias id")
        ),
        format!(
            "/api/settings/sessions/{}",
            session.text("id").expect("session id")
        ),
    ] {
        assert_eq!(
            app.delete(&path, &[("cookie", &bob), origin])
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "foreign delete should be hidden: {path}"
        );
    }
    assert_eq!(
        app.delete(
            "/api/settings/sessions/revoke-others",
            &[("cookie", &bob), origin]
        )
        .await
        .status(),
        StatusCode::OK
    );
    let alice_sessions = db
        .query_one(
            "SELECT COUNT(*) AS count FROM sessions WHERE user_id = 'usr_alice'",
            &[],
        )
        .await
        .expect("count Alice sessions")
        .expect("count result");
    assert!(alice_sessions.i64("count").expect("count") >= 1);
}

#[tokio::test]
async fn settings_pages_redirect_and_render_with_section_navigation() {
    let (app, _, _) = setup().await;
    let cookie = login(&app).await;
    let redirect = app.get("/settings", &[("cookie", &cookie)]).await;
    assert_eq!(redirect.status(), StatusCode::FOUND);

    for (section, title) in [
        ("account", "Account"),
        ("inbox", "Inbox"),
        ("security", "Security"),
        ("api-keys", "API keys"),
        ("app-passwords", "App passwords"),
        ("rules", "Rules"),
        ("mailboxes", "Mailboxes"),
        ("import", "Import"),
        ("export", "Export"),
    ] {
        let response = app
            .get(&format!("/settings/{section}"), &[("cookie", &cookie)])
            .await;
        assert_eq!(response.status(), StatusCode::OK, "section {section}");
        let body = String::from_utf8_lossy(response.body());
        assert!(body.contains(title), "section title missing: {section}");
        assert!(body.contains("Settings sections"));
    }
    assert_eq!(
        app.get("/settings/no-such-page", &[("cookie", &cookie)])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn import_jobs_and_mbox_exports_are_scoped_to_the_mailbox_owner() {
    let (app, db, _) = setup().await;
    let alice = login(&app).await;
    let bob = login_as(&app, "bob@example.test").await;
    let exported = app
        .get(
            "/api/export/messages?mailbox_id=mb_alice&format=mbox",
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(exported.status(), StatusCode::OK);
    let mbox = String::from_utf8_lossy(exported.body());
    assert!(mbox.contains("From wasi-mailer-export"));
    assert!(mbox.contains("Subject:"));
    assert_eq!(
        app.get(
            "/api/export/messages?mailbox_id=mb_alice&format=mbox",
            &[("cookie", &bob)],
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    db.execute(
        "INSERT INTO import_jobs
         (id, user_id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, created_at, updated_at)
         VALUES ('alice-import-id', 'usr_alice', 'mb_alice', 'eml', 'completed', 'message.eml', 100, NULL, 1, 1, 1, 0, 1, 1)",
        &[],
    )
    .await
    .expect("create Alice import job");
    let alice_jobs = app.get("/api/import/jobs", &[("cookie", &alice)]).await;
    assert_eq!(alice_jobs.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(alice_jobs.body()).contains("alice-import-id"));
    let bob_jobs = app.get("/api/import/jobs", &[("cookie", &bob)]).await;
    assert_eq!(bob_jobs.status(), StatusCode::OK);
    assert!(!String::from_utf8_lossy(bob_jobs.body()).contains("alice-import-id"));
    for action in ["cancel", "resume"] {
        let response = app
            .post_json(
                &format!("/api/import/jobs/alice-import-id/{action}"),
                &serde_json::json!({}),
                &[("cookie", &bob), ("origin", "http://localhost:8787")],
            )
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{action}");
    }
    let foreign_upload = app
        .request(
            http::Method::POST,
            "/api/import/messages",
            &[
                ("cookie", &bob),
                ("origin", "http://localhost:8787"),
                ("x-mailbox-id", "mb_alice"),
                ("x-import-source", "eml"),
                ("x-import-filename", "private.eml"),
            ],
            Bytes::from_static(
                b"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: private\r\n\r\nBody",
            ),
        )
        .await;
    assert_eq!(foreign_upload.status(), StatusCode::NOT_FOUND);

    let imap = app
        .post_json(
            "/api/import/imap",
            &serde_json::json!({
                "mailbox_id":"mb_alice", "host":"127.0.0.1", "port":1,
                "tls":true, "username":"alice", "password":"temporary-secret", "folder":"INBOX"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(imap.status(), StatusCode::BAD_REQUEST);
    assert!(!String::from_utf8_lossy(imap.body()).contains("temporary-secret"));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture errors need contextual diagnostics"
)]
async fn mbox_export_reads_more_than_one_database_page() {
    let (app, db, _) = setup().await;
    let alice = login(&app).await;
    db.execute(
        "WITH RECURSIVE seq(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM seq WHERE n < 500)
         INSERT INTO messages
         (id, mailbox_id, folder_id, thread_id, sender_name, sender_address, recipient_addresses, subject, snippet, body_text, received_at)
         SELECT 'paging-' || n, 'mb_alice', 'fld_mb_alice_inbox', 'paging-' || n,
                'Sender', 'sender@example.test', 'alice@example.test',
                'paged-subject-' || n, 'snippet', 'Body', 1764672000 + n FROM seq",
        &[],
    )
    .await
    .expect("seed 501 messages");
    let exported = app
        .get(
            "/api/export/messages?mailbox_id=mb_alice&format=mbox",
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(exported.status(), StatusCode::OK);
    let mbox = String::from_utf8_lossy(exported.body());
    assert!(mbox.contains("Subject: paged-subject-0"));
    assert!(mbox.contains("Subject: paged-subject-500"));
    assert!(mbox.matches("From wasi-mailer-export").count() >= 501);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture errors need contextual diagnostics"
)]
async fn rules_editor_and_api_preserve_multiple_conditions_and_actions() {
    let (app, _, _) = setup().await;
    let alice = login(&app).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let page = app.get("/settings/rules", &[("cookie", &alice)]).await;
    let html = String::from_utf8_lossy(page.body());
    assert!(html.contains("data-rule-add=\"condition\""));
    assert!(html.contains("data-rule-add=\"action\""));
    assert!(html.contains("data-rule-remove=\"condition\""));
    assert!(html.contains("data-rule-remove=\"action\""));
    let create = app
        .post_json(
            "/api/rules",
            &serde_json::json!({
                "mailbox_id":"mb_alice", "name":"Multi-row", "match_mode":"any",
                "conditions":[
                    {"field":"from","op":"contains","value":"sender.test"},
                    {"field":"subject","op":"starts_with","value":"Report"}
                ],
                "actions":[
                    {"kind":"mark_read","value":""},
                    {"kind":"star","value":""}
                ]
            }),
            &headers,
        )
        .await;
    assert_eq!(create.status(), StatusCode::CREATED);
    let list = app
        .get("/api/rules?mailbox_id=mb_alice", &[("cookie", &alice)])
        .await;
    let rules: serde_json::Value = serde_json::from_slice(list.body()).expect("rule list");
    assert_eq!(
        rules["rules"][0]["conditions"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        rules["rules"][0]["actions"].as_array().map(Vec::len),
        Some(2)
    );
}

#[tokio::test]
async fn session_activity_metadata_updates_at_most_once_per_minute() {
    let (app, db, now) = setup().await;
    let cookie = login(&app).await;
    let first = app
        .get(
            "/api/auth/me",
            &[
                ("cookie", &cookie),
                ("user-agent", "settings-parity-test/1"),
                ("x-real-ip", "192.0.2.10"),
            ],
        )
        .await;
    assert_eq!(first.status(), StatusCode::OK);

    let session = db
        .query_one(
            "SELECT last_seen_at, user_agent, ip FROM sessions WHERE user_id = ?",
            &[SqlValue::from("usr_alice")],
        )
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    assert_eq!(
        session.i64("last_seen_at").ok(),
        Some(now.load(Ordering::SeqCst))
    );
    assert_eq!(
        session.text("user_agent").ok().as_deref(),
        Some("settings-parity-test/1")
    );
    assert_eq!(session.text("ip").ok().as_deref(), Some("192.0.2.10"));

    now.store(1_764_671_059, Ordering::SeqCst);
    let second = app
        .get(
            "/api/auth/me",
            &[
                ("cookie", &cookie),
                ("user-agent", "settings-parity-test/2"),
                ("x-real-ip", "192.0.2.11"),
            ],
        )
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let unchanged = db
        .query_one(
            "SELECT last_seen_at, user_agent, ip FROM sessions WHERE user_id = ?",
            &[SqlValue::from("usr_alice")],
        )
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    assert_eq!(unchanged.i64("last_seen_at").ok(), Some(1_764_671_000));
    assert_eq!(
        unchanged.text("user_agent").ok().as_deref(),
        Some("settings-parity-test/1")
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn profile_avatar_password_and_totp_lifecycles() {
    let (app, db, now) = setup().await;
    let cookie = login(&app).await;

    let profile = app
        .put_json(
            "/api/settings/profile",
            &serde_json::json!({"display_name":"Alice Updated","reset_email":"alice.recovery@example.test"}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(profile.status(), StatusCode::OK);
    let png = b"\x89PNG\r\n\x1a\nsettings-avatar";
    let avatar = app
        .request(
            http::Method::POST,
            "/api/profile/avatar",
            &[
                ("cookie", &cookie),
                ("origin", "http://localhost:8787"),
                ("content-type", "image/png"),
            ],
            bytes::Bytes::copy_from_slice(png),
        )
        .await;
    assert_eq!(avatar.status(), StatusCode::OK);
    assert_eq!(
        app.get("/api/profile/avatar/usr_alice", &[("cookie", &cookie)])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/profile/avatar/usr_bob", &[("cookie", &cookie)])
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let enroll = app
        .post_json(
            "/api/mfa/totp/enroll",
            &serde_json::json!({}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(enroll.status(), StatusCode::OK);
    let enrollment: serde_json::Value =
        serde_json::from_slice(enroll.body()).expect("valid enrollment JSON");
    assert!(
        enrollment["qr_svg"]
            .as_str()
            .is_some_and(|svg| svg.contains("<svg"))
    );
    let secret = enrollment["secret_b32"].as_str().expect("TOTP secret");
    let code = generate_totp(
        &wasi_mailer::mfa::base32_decode(secret).expect("base32 secret"),
        now.load(Ordering::SeqCst),
    )
    .expect("current TOTP");
    let verify = app
        .post_json(
            "/api/mfa/totp/verify",
            &serde_json::json!({"code":code}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(verify.status(), StatusCode::OK);
    let recovery = app
        .post_json(
            "/api/mfa/totp/recovery-codes",
            &serde_json::json!({"code":code}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(recovery.status(), StatusCode::OK);
    step_up(&app, &cookie, Some(&code)).await;
    let disable = app
        .post_json(
            "/api/mfa/totp/disable",
            &serde_json::json!({"code":code}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(disable.status(), StatusCode::OK);

    let other_cookie = login(&app).await;
    let password = app
        .post_json(
            "/api/settings/password",
            &serde_json::json!({
                "current_password": DEMO_PASSWORD,
                "new_password": "A-strong-password-123",
                "confirm_password": "A-strong-password-123"
            }),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(password.status(), StatusCode::OK);
    assert_eq!(
        app.get("/api/auth/me", &[("cookie", &other_cookie)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let count = db
        .query_one(
            "SELECT COUNT(*) AS count FROM sessions WHERE user_id = ?",
            &[SqlValue::from("usr_alice")],
        )
        .await
        .expect("query sessions")
        .expect("session count");
    assert_eq!(count.i64("count").expect("count value"), 1);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn api_keys_enforce_scope_expiry_and_revoke_and_jmap_basic_auth() {
    let (app, db, now) = setup().await;
    let cookie = login(&app).await;
    step_up(&app, &cookie, None).await;
    let create = app
        .post_json(
            "/api/settings/api-keys",
            &serde_json::json!({"name":"Reader","scopes":["messages:read"],"expires_in_days":30}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(create.status(), StatusCode::CREATED);
    let key: serde_json::Value = serde_json::from_slice(create.body()).expect("key JSON");
    let token = key["token"].as_str().expect("one-time token");
    assert!(token.starts_with("mg_") && token.split('_').count() == 3);
    let bearer_value = format!("Bearer {token}");
    let bearer = [("authorization", bearer_value.as_str())];
    assert_eq!(
        app.get("/api/messages/counts", &bearer).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/settings/profile", &bearer).await.status(),
        StatusCode::FORBIDDEN
    );
    let key_id = key["id"].as_str().expect("key id");
    let last_used = db
        .query_one(
            "SELECT last_used_at FROM api_keys WHERE id = ?",
            &[SqlValue::from(key_id)],
        )
        .await
        .expect("last-used query")
        .expect("API key row");
    assert_eq!(
        last_used.opt_i64("last_used_at").expect("timestamp"),
        Some(now.load(Ordering::SeqCst))
    );
    let expired_at = now.load(Ordering::SeqCst) - 1;
    db.execute(
        "UPDATE api_keys SET expires_at = ? WHERE id = ?",
        &[SqlValue::from(expired_at), SqlValue::from(key_id)],
    )
    .await
    .expect("expire test key");
    assert_eq!(
        app.get("/api/messages/counts", &bearer).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.delete(
            &format!("/api/settings/api-keys/{key_id}"),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")]
        )
        .await
        .status(),
        StatusCode::OK
    );

    let device = app
        .post_json(
            "/api/settings/app-passwords",
            &serde_json::json!({"label":"JMAP test"}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(device.status(), StatusCode::CREATED);
    let device: serde_json::Value = serde_json::from_slice(device.body()).expect("device JSON");
    assert_eq!(device["server"], "http://localhost:8787/.well-known/jmap");
    let credentials = STANDARD.encode(format!(
        "{DEMO_ALICE_EMAIL}:{}",
        device["password"].as_str().expect("device key")
    ));
    let basic = format!("Basic {credentials}");
    assert_eq!(
        app.get("/.well-known/jmap", &[("authorization", basic.as_str())])
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn aliases_are_unique_and_mailbox_scoped() {
    let (app, _, _) = setup().await;
    let alice = login(&app).await;
    let created = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "address":"help@example.test",
                "display_name":"Help"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let duplicate = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "address":"HELP@example.test",
                "display_name":"Help"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(duplicate.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let foreign = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({
                "mailbox_id":"mb_bob",
                "address":"private@example.test",
                "display_name":"Private"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn inbox_rule_endpoints_reject_foreign_mailboxes() {
    let (app, db, _) = setup().await;
    let _alice = login(&app).await;
    let bob = login_as(&app, "bob@example.test").await;
    let alice_user = db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from("alice@example.test")],
        )
        .await
        .expect("query Alice")
        .expect("Alice exists");
    let alice_id = alice_user.text("id").expect("read Alice ID");
    db.execute(
        "INSERT INTO inbox_rules
         (id, user_id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json, created_at, updated_at)
         VALUES ('rule-id-or-test', ?, 'mb_alice', 'Owner rule', 1, 10, 'all',
                 '[{\"field\":\"subject\",\"op\":\"contains\",\"value\":\"test\"}]',
                 '[{\"kind\":\"mark_read\",\"value\":\"\"}]', 1, 1)",
        &[SqlValue::from(alice_id.as_str())],
    )
    .await
    .expect("seed Alice rule");
    let origin = [
        ("cookie", bob.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    assert_eq!(
        app.get("/api/rules?mailbox_id=mb_alice", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post_json(
            "/api/rules",
            &serde_json::json!({
                "mailbox_id":"mb_alice","name":"foreign","match_mode":"all",
                "conditions":[{"field":"subject","op":"contains","value":"x"}],
                "actions":[{"kind":"mark_read","value":""}]
            }),
            &origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let update = serde_json::json!({
        "mailbox_id":"mb_alice","name":"Changed","match_mode":"all",
        "conditions":[{"field":"subject","op":"contains","value":"x"}],
        "actions":[{"kind":"mark_read","value":""}]
    });
    assert_eq!(
        app.put_json("/api/rules/rule-id-or-test", &update, &origin)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.delete("/api/rules/rule-id-or-test", &origin)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post_json(
            "/api/rules/reorder",
            &serde_json::json!({"mailbox_id":"mb_alice","ids":["rule-id-or-test"]}),
            &origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post_json(
            "/api/rules/rule-id-or-test/apply",
            &serde_json::json!({"mailbox_id":"mb_alice"}),
            &origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let unchanged = db
        .query_one(
            "SELECT name FROM inbox_rules WHERE id = 'rule-id-or-test'",
            &[],
        )
        .await
        .expect("query seeded rule")
        .expect("Alice rule still exists");
    assert_eq!(unchanged.text("name").expect("rule name"), "Owner rule");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn mailbox_settings_sanitize_signatures_and_scope_sharing_and_aliases() {
    let (app, db, _) = setup().await;
    let alice = login(&app).await;
    let bob = login_as(&app, "bob@example.test").await;
    let alice_origin = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let bob_origin = [
        ("cookie", bob.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let saved = app
        .put_json(
            "/api/settings/mailboxes/mb_alice",
            &serde_json::json!({
                "display_name":"Alice Studio",
                "signature":"<p onclick=\"bad()\"><b>Thanks</b><script>steal()</script></p>"
            }),
            &alice_origin,
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let stored = db
        .query_one(
            "SELECT m.display_name, ms.signature FROM mailboxes m JOIN mailbox_settings ms ON ms.mailbox_id = m.id WHERE m.id = 'mb_alice'",
            &[],
        )
        .await
        .expect("query mailbox signature")
        .expect("mailbox settings exist");
    assert_eq!(
        stored.text("display_name").expect("display name"),
        "Alice Studio"
    );
    let signature = stored.text("signature").expect("signature");
    assert!(signature.contains("<b>Thanks</b>"));
    assert!(!signature.contains("script"));
    assert!(!signature.contains("onclick"));
    assert_eq!(
        app.get(
            "/api/settings/aliases?mailbox_id=mb_alice",
            &[("cookie", &bob)]
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/settings/mailboxes/mb_alice", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let share = app
        .post_json(
            "/api/settings/mailboxes/mb_alice/sharing",
            &serde_json::json!({"email":"bob@example.test","permission":"read_only"}),
            &alice_origin,
        )
        .await;
    assert_eq!(share.status(), StatusCode::CREATED);
    assert_eq!(
        app.get("/api/settings/mailboxes/mb_alice", &[("cookie", &bob)])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get(
            "/api/settings/mailboxes/mb_alice/sharing",
            &[("cookie", &bob)],
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.put_json(
            "/api/settings/mailboxes/mb_alice",
            &serde_json::json!({"display_name":"No","signature":""}),
            &bob_origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let alias = app
        .post_json(
            "/api/settings/aliases",
            &serde_json::json!({"mailbox_id":"mb_alice","address":"hello@example.test"}),
            &alice_origin,
        )
        .await;
    assert_eq!(alias.status(), StatusCode::CREATED);
    let alias_id = serde_json::from_slice::<serde_json::Value>(alias.body())
        .ok()
        .and_then(|value| value["id"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert_eq!(
        app.get(
            "/api/settings/aliases?mailbox_id=mb_alice",
            &[("cookie", &bob)]
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.delete(&format!("/api/settings/aliases/{alias_id}"), &bob_origin)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.delete(
            "/api/settings/mailboxes/mb_alice/sharing/usr_bob",
            &bob_origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post_json(
            "/api/settings/mailboxes/mb_alice/sharing",
            &serde_json::json!({"email":"alice@example.test","permission":"full_access"}),
            &bob_origin,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.delete(
            "/api/settings/mailboxes/mb_alice/sharing/usr_bob",
            &alice_origin,
        )
        .await
        .status(),
        StatusCode::OK
    );
}
