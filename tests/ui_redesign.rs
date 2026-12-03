//! Integration tests for the UI/UX redesign backend enablers and SSR routes.

#![allow(missing_docs)]

use std::sync::Arc;

use http::StatusCode;
use serde_json::Value;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::repo::is_safe_inline_mime;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::sanitize::sanitize_email_html_report;
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{
    DEMO_ALICE_EMAIL, DEMO_PASSWORD, seed_demo_data, seed_workspace_demo_data,
};

struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn setup() -> TestApp {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;
    let _ = seed_workspace_demo_data(db.as_ref(), store.as_ref()).await;
    let state = Arc::new(AppState {
        db,
        store,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::new(64)),
        clock: Arc::new(FixedClock(1_764_670_500)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost".to_owned()],
    });
    TestApp::new(build_router(state).ok().unwrap_or_else(|| unreachable!()))
}

async fn login_cookie(app: &TestApp, email: &str) -> String {
    let resp = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": email, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let raw = resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    raw.split(';').next().unwrap_or("").to_owned()
}

fn body_text(resp: &http::Response<bytes::Bytes>) -> String {
    String::from_utf8_lossy(resp.body()).into_owned()
}

fn body_json(resp: &http::Response<bytes::Bytes>) -> Value {
    serde_json::from_slice(resp.body()).unwrap_or(Value::Null)
}

#[test]
fn sanitizer_counts_remote_images_and_preserves_cid_inline() {
    let raw = r#"<p>Hi</p><img src="cid:logo@mail.test" alt="logo"><img src="https://tracker.evil/px.gif">"#;
    let blocked = sanitize_email_html_report(raw, false);
    assert_eq!(blocked.blocked_remote_images, 1);
    assert!(blocked.html.contains("cid:logo@mail.test"));
    assert!(!blocked.html.contains("tracker.evil"));

    let allowed = sanitize_email_html_report(raw, true);
    assert_eq!(allowed.blocked_remote_images, 0);
    assert!(allowed.html.contains("https://tracker.evil/px.gif"));
}

#[test]
fn safe_inline_mime_allowlist_blocks_xss_types() {
    assert!(is_safe_inline_mime("image/png"));
    assert!(is_safe_inline_mime("application/pdf"));
    assert!(is_safe_inline_mime("text/plain; charset=utf-8"));
    assert!(!is_safe_inline_mime("image/svg+xml"));
    assert!(!is_safe_inline_mime("text/html"));
    assert!(!is_safe_inline_mime("application/javascript"));
}

#[tokio::test]
async fn mailboxes_scoped_search_inline_attachments_and_redesigned_pages() {
    let app = setup().await;

    let css = app.get("/static/app.css", &[]).await;
    assert_eq!(css.status(), StatusCode::OK);
    assert!(body_text(&css).contains("--accent"));

    let js = app.get("/static/app.js", &[]).await;
    assert_eq!(js.status(), StatusCode::OK);
    assert!(body_text(&js).contains("openPalette"));

    let alice_cookie = login_cookie(&app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", alice_cookie.as_str())];

    let mbs = app.get("/api/mailboxes", &headers).await;
    assert_eq!(mbs.status(), StatusCode::OK);
    let mbs_json = body_json(&mbs);
    assert!(
        mbs_json["mailboxes"]
            .as_array()
            .is_some_and(|arr| arr.len() >= 2)
    );

    let scoped_ok = app
        .get("/api/search?q=Welcome&mailbox_id=mb_alice", &headers)
        .await;
    assert_eq!(scoped_ok.status(), StatusCode::OK);
    let scoped_forbidden = app
        .get("/api/search?q=Welcome&mailbox_id=mb_bob", &headers)
        .await;
    assert_eq!(scoped_forbidden.status(), StatusCode::OK);
    assert_eq!(body_json(&scoped_forbidden)["total"].as_u64(), Some(0));

    let att_inline = app
        .get("/api/attachments/att_alice_1?disposition=inline", &headers)
        .await;
    assert_eq!(att_inline.status(), StatusCode::OK);
    let cd = att_inline
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cd.starts_with("inline;"));

    let mark = app
        .post_json(
            "/api/messages/msg_alice_1/read",
            &serde_json::json!({ "is_read": true }),
            &[
                ("cookie", alice_cookie.as_str()),
                ("origin", "http://localhost"),
            ],
        )
        .await;
    assert_eq!(mark.status(), StatusCode::OK);

    for path in [
        "/inbox",
        "/search",
        "/contacts",
        "/calendar",
        "/drive",
        "/admin",
        "/settings/account",
    ] {
        let resp = app.get(path, &headers).await;
        assert_eq!(resp.status(), StatusCode::OK, "failed on {path}");
        let html = body_text(&resp);
        assert!(!html.contains("Window (Unix)"), "raw unix header on {path}");
        assert!(!html.contains("POST /api/calendar"), "dev copy on {path}");
        assert!(!html.contains("POST /api/drive"), "dev copy on {path}");
        assert!(!html.contains("(FTS5)"), "FTS5 jargon on {path}");
    }

    // Seeded workspace demo data shows up in Drive, Calendar, and Contacts
    let drive_html = body_text(&app.get("/drive", &headers).await);
    assert!(drive_html.contains("release-notes.md"));
    assert!(drive_html.contains("brand-swatch.png"));

    let cal_html = body_text(&app.get("/calendar", &headers).await);
    assert!(cal_html.contains("Q4 Architecture"));

    let contacts_html = body_text(&app.get("/contacts", &headers).await);
    assert!(contacts_html.contains("Dana Reyes"));

    // Admin direct logo upload & serve
    let png_bytes = bytes::Bytes::from_static(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    let up = app
        .request(
            http::Method::POST,
            "/api/admin/domains/dom_demo/logo",
            &[
                ("cookie", alice_cookie.as_str()),
                ("origin", "http://localhost"),
                ("content-type", "image/png"),
            ],
            png_bytes,
        )
        .await;
    assert_eq!(up.status(), StatusCode::OK);
    let logo_get = app.get("/api/domains/dom_demo/logo", &[]).await;
    assert_eq!(logo_get.status(), StatusCode::OK);
}
