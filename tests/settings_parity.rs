//! Settings route and session metadata integration coverage.

#![allow(missing_docs)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use gol::auth::DEFAULT_SESSION_COOKIE;
use gol::db::sqlite::SqliteDatabase;
use gol::db::{Database, SqlValue, run_migrations};
use gol::mail::MemoryMailTransport;
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::storage::MemoryObjectStore;
use gol::testing::TestApp;
use http::StatusCode;
use mail_gol::routes::{AppState, Clock, build_router};
use mail_gol::schema::MIGRATIONS;
use mail_gol::seed::{DEMO_ALICE_EMAIL, DEMO_PASSWORD, seed_demo_data};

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
        mail_transport: Arc::new(MemoryMailTransport::new()),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(TestClock(Arc::clone(&now))),
        secure_cookies: false,
        secret_key: mail_gol::secret_box::key_from_secret(None),
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    (TestApp::new(router), db, now)
}

async fn login(app: &TestApp) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": DEMO_ALICE_EMAIL, "password": DEMO_PASSWORD}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).unwrap_or_default()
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
