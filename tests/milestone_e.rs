//! Milestone E tests: admin user/mailbox provisioning, shared-mailbox ACLs, domain branding, forwarding.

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
        clock: Arc::new(FixedClock(1_764_700_000)),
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
async fn admin_creates_users_manages_shared_acls_and_branding_without_license_gates() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Non-admin Bob is forbidden from admin endpoints
    let bob_admin = app.get("/api/admin/users", &[("cookie", &bob)]).await;
    assert_eq!(bob_admin.status(), StatusCode::FORBIDDEN);

    // Admin Alice creates Carol + primary mailbox
    let created = app
        .post_json(
            "/api/admin/users",
            &serde_json::json!({
                "email": "carol@example.test",
                "display_name": "Carol Tan",
                "password": "carol-password-123",
                "role": "member",
                "domain_id": "dom_demo"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_json: Value = serde_json::from_slice(created.body()).unwrap_or_default();
    assert_eq!(created_json["user"]["email"], "carol@example.test");

    // Admin Alice grants Bob `send_as` on mb_team -> Bob can now send from mb_team!
    let grant = app
        .post_json(
            "/api/admin/mailboxes/mb_team/access",
            &serde_json::json!({ "user_id": "usr_bob", "permission": "send_as" }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(grant.status(), StatusCode::OK);

    let bob_send = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_team",
                "to": ["alice@example.test"],
                "subject": "Team update from Bob",
                "body_text": "Now permitted!"
            }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_send.status(), StatusCode::ACCEPTED);

    // Admin Alice revokes Bob's access to mb_team -> Bob is blocked again
    let revoke = app
        .delete(
            "/api/admin/mailboxes/mb_team/access/usr_bob",
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(revoke.status(), StatusCode::OK);

    let bob_blocked = app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id": "mb_team",
                "to": ["alice@example.test"],
                "subject": "Should fail now",
                "body_text": "Revoked"
            }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_blocked.status(), StatusCode::FORBIDDEN);

    // Admin updates domain branding (no paid-tier gates!)
    let brand_put = app
        .put_json(
            "/api/admin/domains/dom_demo/branding",
            &serde_json::json!({
                "app_name": "Acme Mail",
                "logo_url": "https://acme.test/logo.svg",
                "accent_color": "#0f766e"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(brand_put.status(), StatusCode::OK);

    let brand_get = app
        .get("/api/domains/dom_demo/branding", &[("cookie", &bob)])
        .await;
    assert_eq!(brand_get.status(), StatusCode::OK);
    let brand_json: Value = serde_json::from_slice(brand_get.body()).unwrap_or_default();
    assert_eq!(brand_json["app_name"], "Acme Mail");
    assert_eq!(brand_json["accent_color"], "#0f766e");
}

#[tokio::test]
async fn forwarding_rules_enforce_full_access_and_email_validation() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Bob (read_only on mb_team) cannot add forwarding rules to mb_team
    let bob_fwd = app
        .post_json(
            "/api/mailboxes/mb_team/forwarding",
            &serde_json::json!({ "forward_to": "bob-personal@external.test", "keep_copy": true }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_fwd.status(), StatusCode::FORBIDDEN);

    // Invalid email -> 422
    let bad_fwd = app
        .post_json(
            "/api/mailboxes/mb_alice/forwarding",
            &serde_json::json!({ "forward_to": "not-an-email", "keep_copy": true }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(bad_fwd.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Alice (full_access on mb_alice) creates, lists, and deletes a forwarding rule
    let created = app
        .post_json(
            "/api/mailboxes/mb_alice/forwarding",
            &serde_json::json!({ "forward_to": "backup@partner.test", "keep_copy": true }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let rule_json: Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let rule_id = rule_json["id"].as_str().unwrap_or("").to_owned();

    let listed = app
        .get("/api/mailboxes/mb_alice/forwarding", &[("cookie", &alice)])
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let list_json: Value = serde_json::from_slice(listed.body()).unwrap_or_default();
    assert_eq!(list_json["rules"].as_array().map(Vec::len), Some(1));

    let deleted = app
        .delete(
            &format!("/api/forwarding/{rule_id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
}
