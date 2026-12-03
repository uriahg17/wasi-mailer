//! Milestone F tests: user-scoped Contacts & Calendar CRUD, vCard 4.0 and iCalendar RFC 5545 export.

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
        clock: Arc::new(FixedClock(1_764_710_000)),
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
async fn contacts_crud_vcard_export_and_user_isolation() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Invalid email -> 422
    let bad = app
        .post_json(
            "/api/contacts",
            &serde_json::json!({ "full_name": "Bad Contact", "email": "not-email" }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Alice creates a contact
    let created = app
        .post_json(
            "/api/contacts",
            &serde_json::json!({
                "full_name": "Dana Reyes",
                "email": "dana@partner.test",
                "organization": "Partner Co"
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let contact: Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let contact_id = contact["id"].as_str().unwrap_or("").to_owned();

    // Bob cannot list or delete Alice's contact
    let bob_list = app.get("/api/contacts", &[("cookie", &bob)]).await;
    let bob_json: Value = serde_json::from_slice(bob_list.body()).unwrap_or_default();
    assert_eq!(bob_json["contacts"].as_array().map(Vec::len), Some(0));

    let bob_del = app
        .delete(
            &format!("/api/contacts/{contact_id}"),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

    // Alice exports vCard 4.0
    let vcf = app.get("/api/contacts.vcf", &[("cookie", &alice)]).await;
    assert_eq!(vcf.status(), StatusCode::OK);
    let vcf_text = std::str::from_utf8(vcf.body()).unwrap_or("");
    assert!(vcf_text.contains("BEGIN:VCARD"));
    assert!(vcf_text.contains("FN:Dana Reyes"));
    assert!(vcf_text.contains("EMAIL:dana@partner.test"));
}

#[tokio::test]
async fn calendar_events_crud_ical_export_and_user_isolation() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // ends_at < starts_at -> 422
    let bad = app
        .post_json(
            "/api/calendar/events",
            &serde_json::json!({
                "title": "Broken",
                "starts_at": 1_764_720_000,
                "ends_at": 1_764_710_000
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Alice creates an event (2025-12-03T00:00:00Z .. +1h -> 1764720000 .. 1764723600)
    let created = app
        .post_json(
            "/api/calendar/events",
            &serde_json::json!({
                "title": "Architecture Sync",
                "location": "Room 4",
                "starts_at": 1_764_720_000,
                "ends_at": 1_764_723_600,
                "reminder_minutes": 10
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_event: Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let event_id = created_event["id"].as_str().unwrap_or_default();
    assert_eq!(created_event["reminder_minutes"], 10);
    let updated = app
        .post_json(
            &format!("/api/calendar/events/{event_id}/reminder"),
            &serde_json::json!({"reminder_minutes":30}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let events = app.get("/api/calendar/events", &[("cookie", &alice)]).await;
    let events: Value = serde_json::from_slice(events.body()).unwrap_or_default();
    assert_eq!(events["events"][0]["reminder_minutes"], 30);
    let invalid_reminder = app
        .post_json(
            &format!("/api/calendar/events/{event_id}/reminder"),
            &serde_json::json!({"reminder_minutes":7}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(invalid_reminder.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Bob sees 0 events
    let bob_list = app.get("/api/calendar/events", &[("cookie", &bob)]).await;
    let bob_json: Value = serde_json::from_slice(bob_list.body()).unwrap_or_default();
    assert_eq!(bob_json["events"].as_array().map(Vec::len), Some(0));

    // Alice exports RFC 5545 .ics
    let ics = app.get("/api/calendar.ics", &[("cookie", &alice)]).await;
    assert_eq!(ics.status(), StatusCode::OK);
    let ics_text = std::str::from_utf8(ics.body()).unwrap_or("");
    assert!(ics_text.contains("BEGIN:VCALENDAR"));
    assert!(ics_text.contains("SUMMARY:Architecture Sync"));
    assert!(ics_text.contains("LOCATION:Room 4"));
    assert!(ics_text.contains("DTSTART:20251203T000000Z"));
}
