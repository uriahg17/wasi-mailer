#![allow(missing_docs)]
#![allow(
    clippy::expect_used,
    reason = "booking tests assert required fixture setup"
)]

use base64::Engine;
use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::db::{Database, SqlValue};
use wasi_mailer::backup::BackupDocument;
use wasi_mailer::booking::{
    AvailabilityRange, BookingEventInput, WeeklyAvailability, ensure_booking_slug,
    save_booking_event,
};
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

fn weekly_hours() -> WeeklyAvailability {
    [(
        "monday".to_owned(),
        vec![AvailabilityRange {
            start: "09:00".to_owned(),
            end: "17:00".to_owned(),
        }],
    )]
    .into_iter()
    .collect()
}

async fn create_event(harness: &support::Harness) {
    save_booking_event(
        harness.db.as_ref(),
        "usr_alice",
        None,
        &BookingEventInput {
            title: "Intro call".to_owned(),
            slug: "intro".to_owned(),
            duration_minutes: 30,
            buffer_minutes: 15,
            availability: weekly_hours(),
            enabled: true,
        },
        harness.state.clock.now_unix(),
    )
    .await
    .expect("create booking event");
}

#[tokio::test]
async fn booking_slug_defaults_from_name_and_legacy_links_redirect_to_custom_slug() {
    let harness = support::setup().await;
    assert_eq!(
        ensure_booking_slug(harness.db.as_ref(), "usr_alice")
            .await
            .expect("default booking slug"),
        "alice-chen"
    );
    harness
        .db
        .execute(
            "UPDATE users SET booking_slug = 'alice-public' WHERE id = 'usr_alice'",
            &[],
        )
        .await
        .expect("custom booking slug");
    create_event(&harness).await;
    let response = harness
        .app
        .request(Method::GET, "/book/alice/intro", &[], Bytes::new())
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("/book/alice-public/intro")
    );
}

#[tokio::test]
async fn public_booking_creates_calendar_event_and_emails_both_parties_with_ics() {
    let harness = support::setup().await;
    create_event(&harness).await;
    let page = harness
        .app
        .request(Method::GET, "/book/alice/intro", &[], Bytes::new())
        .await;
    assert_eq!(page.status(), StatusCode::FOUND);
    assert_eq!(
        page.headers()
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("/book/alice-chen/intro")
    );
    let page = harness
        .app
        .request(Method::GET, "/book/alice-chen/intro", &[], Bytes::new())
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(page.body()).contains("booking-calendar-days"));

    let response = harness
        .app
        .request(
            Method::GET,
            "/api/book/alice/intro/slots?date=2030-01-07&timezone=America%2FNew_York",
            &[],
            Bytes::new(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let slots: serde_json::Value = serde_json::from_slice(response.body()).expect("slot response");
    let first_slot = slots["slots"][0]["starts_at"].as_i64().expect("slot start");

    let created = harness
        .app
        .post_json(
            "/api/book/alice/intro",
            &serde_json::json!({
                "name":"Guest",
                "email":"guest@example.net",
                "starts_at":first_slot,
                "timezone":"America/New_York",
                "website":""
            }),
            &[],
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value =
        serde_json::from_slice(created.body()).expect("booking result");
    assert_eq!(created["confirmed"], true);
    let event = harness
        .db
        .query_one(
            "SELECT title FROM calendar_events WHERE user_id = 'usr_alice' AND starts_at = ?",
            &[SqlValue::from(first_slot)],
        )
        .await
        .expect("calendar query")
        .expect("created event");
    assert_eq!(
        event.text("title").expect("event title"),
        "Intro call with Guest"
    );
    let sent = harness.fallback.sent_messages().expect("sent mail");
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|message| {
        String::from_utf8_lossy(&message.raw_mime)
            .contains("text/calendar; charset=utf-8; method=REQUEST")
    }));
    let encoded_invite = base64::engine::general_purpose::STANDARD.encode("BEGIN:VCALENDAR");
    assert!(
        sent.iter().all(|message| {
            String::from_utf8_lossy(&message.raw_mime).contains(&encoded_invite)
        })
    );
}

#[tokio::test]
async fn calendar_booking_tab_manages_event_types() {
    let harness = support::setup().await;
    let cookie = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let page = harness
        .app
        .request(
            Method::GET,
            "/calendar?tab=booking",
            &[("cookie", &cookie)],
            Bytes::new(),
        )
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8_lossy(page.body());
    assert!(html.contains("Booking event types"));
    assert!(html.contains("booking-event-cards"));
    let response = harness
        .app
        .post_json(
            "/api/calendar/booking-events",
            &serde_json::json!({
                "title":"Design review",
                "slug":"design-review",
                "duration_minutes":45,
                "buffer_minutes":10,
                "availability":weekly_hours(),
                "enabled":true
            }),
            &[("cookie", &cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let listed = harness
        .app
        .request(
            Method::GET,
            "/api/calendar/booking-events",
            &[("cookie", &cookie)],
            Bytes::new(),
        )
        .await;
    let listed: serde_json::Value =
        serde_json::from_slice(listed.body()).expect("booking event list");
    assert_eq!(listed["events"][0]["slug"], "design-review");
    let exported = harness
        .app
        .get("/api/admin/backup/export", &[("cookie", &cookie)])
        .await;
    assert_eq!(exported.status(), StatusCode::OK);
    let exported: BackupDocument = serde_json::from_slice(exported.body()).expect("booking backup");
    let booking_table = exported
        .additional_tables
        .iter()
        .find(|table| table.table == "booking_events")
        .expect("booking table in backup");
    assert_eq!(booking_table.rows.len(), 1);
}

#[tokio::test]
async fn booking_honeypot_never_creates_events_and_rate_limit_is_enforced() {
    let harness = support::setup().await;
    create_event(&harness).await;
    let response = harness
        .app
        .request(
            Method::GET,
            "/api/book/alice/intro/slots?date=2030-01-07&timezone=America%2FNew_York",
            &[],
            Bytes::new(),
        )
        .await;
    let slots: serde_json::Value = serde_json::from_slice(response.body()).expect("slot response");
    let starts_at = slots["slots"][0]["starts_at"].as_i64().expect("slot start");
    for attempt in 0..6 {
        let response = harness
            .app
            .post_json(
                "/api/book/alice/intro",
                &serde_json::json!({
                    "name":"Bot",
                    "email":"bot@example.net",
                    "starts_at":starts_at,
                    "timezone":"America/New_York",
                    "website":"filled"
                }),
                &[],
            )
            .await;
        if attempt < 5 {
            assert_eq!(response.status(), StatusCode::OK);
            let body: serde_json::Value =
                serde_json::from_slice(response.body()).expect("honeypot response");
            assert_eq!(body["confirmed"], true);
        } else {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        }
    }
    let events = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM calendar_events
             WHERE user_id = 'usr_alice' AND starts_at = ?",
            &[SqlValue::from(starts_at)],
        )
        .await
        .expect("calendar count")
        .expect("count row");
    assert_eq!(events.i64("count").expect("event count"), 0);
    assert!(
        harness
            .fallback
            .sent_messages()
            .expect("sent mail")
            .is_empty()
    );
}

#[tokio::test]
async fn public_slots_exclude_times_in_the_past() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    let availability = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ]
    .into_iter()
    .map(|day| {
        (
            day.to_owned(),
            vec![AvailabilityRange {
                start: "00:00".to_owned(),
                end: "23:59".to_owned(),
            }],
        )
    })
    .collect();
    save_booking_event(
        harness.db.as_ref(),
        "usr_alice",
        None,
        &BookingEventInput {
            title: "Anytime".to_owned(),
            slug: "anytime".to_owned(),
            duration_minutes: 30,
            buffer_minutes: 0,
            availability,
            enabled: true,
        },
        now,
    )
    .await
    .expect("create booking event");
    harness
        .db
        .execute(
            "DELETE FROM calendar_events WHERE user_id = ?",
            &[SqlValue::from("usr_alice")],
        )
        .await
        .expect("clear demo calendar events");
    let date = chrono::DateTime::<chrono::Utc>::from_timestamp(now, 0)
        .expect("test clock timestamp")
        .format("%Y-%m-%d");
    let response = harness
        .app
        .request(
            Method::GET,
            &format!("/api/book/alice/anytime/slots?date={date}&timezone=UTC"),
            &[],
            Bytes::new(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let slots: serde_json::Value = serde_json::from_slice(response.body()).expect("slot response");
    let starts_at = slots["slots"]
        .as_array()
        .expect("slots")
        .iter()
        .map(|slot| slot["starts_at"].as_i64().expect("slot start"))
        .collect::<Vec<_>>();
    assert!(!starts_at.is_empty());
    assert!(starts_at.iter().all(|starts_at| *starts_at > now));
}
