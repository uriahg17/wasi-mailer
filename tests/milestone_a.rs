//! Milestone A end-to-end HTTP feature tests using `wasi_forge::testing::TestApp`.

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
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{
    DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSKEY_EMAIL, DEMO_PASSWORD, seed_demo_data,
};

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
        clock: Arc::new(FixedClock(1_764_671_000)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    TestApp::new(router)
}

#[tokio::test]
async fn auth_login_me_logout_and_passkey_sentinel() {
    let app = setup_app().await;

    // Unauthenticated /api/auth/me fails closed
    let unauth = app.get("/api/auth/me", &[]).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Wrong password fails
    let bad_pw = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_ALICE_EMAIL, "password": "wrong" }),
            &[],
        )
        .await;
    assert_eq!(bad_pw.status(), StatusCode::UNAUTHORIZED);

    // Passkey-only sentinel is rejected even if caller submits the literal sentinel
    let passkey = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_PASSKEY_EMAIL, "password": "!passkey-only" }),
            &[],
        )
        .await;
    assert_eq!(passkey.status(), StatusCode::UNAUTHORIZED);

    // Valid login sets forge_session cookie
    let login = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_ALICE_EMAIL, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = TestApp::extract_cookie(&login, DEFAULT_SESSION_COOKIE).unwrap_or_default();
    assert!(cookie.starts_with("forge_session=sess_"));

    // /api/auth/me succeeds with cookie
    let me = app.get("/api/auth/me", &[("cookie", &cookie)]).await;
    assert_eq!(me.status(), StatusCode::OK);
    let me_json: Value = serde_json::from_slice(me.body()).unwrap_or_default();
    assert_eq!(me_json["user"]["email"], DEMO_ALICE_EMAIL);

    // Logout revokes session (requires valid Origin for cookie-auth POST)
    let logout = app
        .post_json(
            "/api/auth/logout",
            &serde_json::json!({}),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(logout.status(), StatusCode::OK);

    // Revoked session is rejected
    let after_logout = app.get("/api/auth/me", &[("cookie", &cookie)]).await;
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn folders_messages_sanitization_attachments_and_idor_isolation() {
    let app = setup_app().await;

    // Login as Alice
    let alice_login = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_ALICE_EMAIL, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    let alice_cookie =
        TestApp::extract_cookie(&alice_login, DEFAULT_SESSION_COOKIE).unwrap_or_default();

    // Folders list includes Alice's personal + Team shared mailboxes
    let folders_resp = app.get("/api/folders", &[("cookie", &alice_cookie)]).await;
    assert_eq!(folders_resp.status(), StatusCode::OK);
    let folders_json: Value = serde_json::from_slice(folders_resp.body()).unwrap_or_default();
    let folders = folders_json["folders"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        folders
            .iter()
            .any(|f| f["id"] == "fld_mb_alice_inbox" && f["unread_count"] == 1)
    );
    assert!(
        folders
            .iter()
            .any(|f| f["id"] == "fld_mb_team_inbox" && f["unread_count"] == 1)
    );

    // Paginated inbox messages for Alice returns both Alice's inbox + Team inbox (2 messages)
    let list_resp = app
        .get(
            "/api/messages?folder=inbox&page=1&per_page=10",
            &[("cookie", &alice_cookie)],
        )
        .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value = serde_json::from_slice(list_resp.body()).unwrap_or_default();
    assert_eq!(list_json["total"], 2);

    // Message detail sanitizes <script> and tracking pixel <img>
    let detail_resp = app
        .get("/api/messages/msg_alice_1", &[("cookie", &alice_cookie)])
        .await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: Value = serde_json::from_slice(detail_resp.body()).unwrap_or_default();
    let html = detail_json["body_html_sanitized"].as_str().unwrap_or("");
    assert!(html.contains("<strong>architecture checklist</strong>"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("tracker.evil"));
    assert_eq!(detail_json["attachments"][0]["id"], "att_alice_1");

    // Attachment download succeeds for Alice
    let att_resp = app
        .get("/api/attachments/att_alice_1", &[("cookie", &alice_cookie)])
        .await;
    assert_eq!(att_resp.status(), StatusCode::OK);
    assert!(
        std::str::from_utf8(att_resp.body())
            .unwrap_or("")
            .contains("Milestone A checklist")
    );

    // HTML SSR inbox & message pages render for Alice
    let inbox_html = app.get("/inbox", &[("cookie", &alice_cookie)]).await;
    assert_eq!(inbox_html.status(), StatusCode::OK);
    assert!(
        std::str::from_utf8(inbox_html.body())
            .unwrap_or("")
            .contains("Q4 Architecture Notes")
    );

    // Login as Bob: Bob can see shared team message, MUST NOT see Alice's private message/attachment
    let bob_login = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_BOB_EMAIL, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    let bob_cookie =
        TestApp::extract_cookie(&bob_login, DEFAULT_SESSION_COOKIE).unwrap_or_default();

    let bob_team = app
        .get("/api/messages/msg_team_1", &[("cookie", &bob_cookie)])
        .await;
    assert_eq!(bob_team.status(), StatusCode::OK);

    let bob_idor_msg = app
        .get("/api/messages/msg_alice_1", &[("cookie", &bob_cookie)])
        .await;
    assert_eq!(bob_idor_msg.status(), StatusCode::NOT_FOUND);

    let bob_idor_att = app
        .get("/api/attachments/att_alice_1", &[("cookie", &bob_cookie)])
        .await;
    assert_eq!(bob_idor_att.status(), StatusCode::NOT_FOUND);

    let bob_idor_mb = app
        .get(
            "/api/messages?mailbox_id=mb_alice",
            &[("cookie", &bob_cookie)],
        )
        .await;
    assert_eq!(bob_idor_mb.status(), StatusCode::NOT_FOUND);
}
