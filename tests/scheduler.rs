#![allow(missing_docs)]

use wasi_forge::db::{Database, SqlValue};
use wasi_mailer::scheduler::run_scheduled;

#[path = "support/phase5.rs"]
mod support;

#[tokio::test]
#[expect(clippy::expect_used, reason = "scheduler fixture diagnostics")]
async fn five_minute_scheduler_awakes_snoozed_messages() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    harness
        .db
        .execute(
            "UPDATE messages SET snoozed_until = ? WHERE id = 'msg_alice_snoozed'",
            &[SqlValue::from(now - 1)],
        )
        .await
        .expect("seed expired snooze");
    let report = run_scheduled(&harness.state, now, "*/5 * * * *")
        .await
        .expect("five-minute scheduled run");
    assert_eq!(report.snoozes_awakened, 1);
    assert_eq!(report.calendar_reminders_dispatched, 0);
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT snoozed_until FROM messages WHERE id = 'msg_alice_snoozed'",
                &[],
            )
            .await
            .expect("snooze query")
            .expect("snoozed message")
            .opt_i64("snoozed_until")
            .expect("snooze timestamp"),
        None
    );
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "scheduler reminder fixture diagnostics")]
async fn five_minute_scheduler_dispatches_due_calendar_reminders_once() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    harness
        .db
        .execute(
            "INSERT INTO calendar_events
                (id, user_id, uid, title, starts_at, ends_at, reminder_minutes, created_at, updated_at)
             VALUES ('event-reminder', 'usr_alice', 'event-reminder@local.test', 'Design review', ?, ?, 5, ?, ?)",
            &[
                SqlValue::from(now + 300),
                SqlValue::from(now + 3_900),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await
        .expect("seed due calendar reminder");

    let report = run_scheduled(&harness.state, now, "*/5 * * * *")
        .await
        .expect("scheduled reminder run");
    assert_eq!(report.calendar_reminders_dispatched, 1);
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT reminder_sent_at FROM calendar_events WHERE id = 'event-reminder'",
                &[],
            )
            .await
            .expect("reminder status query")
            .expect("calendar event")
            .opt_i64("reminder_sent_at")
            .expect("reminder timestamp"),
        Some(now)
    );
    let topics = vec!["mailbox:mb_alice".to_owned()];
    let events = harness
        .state
        .events
        .recent_for_topics(&topics, now)
        .await
        .expect("realtime reminder events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "calendar.reminder");
    assert_eq!(events[0].payload["title"], "Design review");

    let rerun = run_scheduled(&harness.state, now, "*/5 * * * *")
        .await
        .expect("repeat scheduled reminder run");
    assert_eq!(rerun.calendar_reminders_dispatched, 0);
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "scheduler fixture diagnostics")]
async fn daily_scheduler_removes_expired_sessions_and_challenges() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    harness
        .db
        .execute(
            "INSERT INTO sessions (id, user_id, token_hash, created_at, expires_at)
             VALUES ('expired-scheduler-session', 'usr_alice', 'expired-scheduler-token', ?, ?)",
            &[SqlValue::from(now - 100), SqlValue::from(now - 1)],
        )
        .await
        .expect("expired session");
    harness
        .db
        .execute(
            "INSERT INTO webauthn_challenges (challenge, user_id, purpose, expires_at)
             VALUES ('expired-scheduler-challenge', 'usr_alice', 'register', ?)",
            &[SqlValue::from(now - 1)],
        )
        .await
        .expect("expired challenge");
    let report = run_scheduled(&harness.state, now, "0 3 * * *")
        .await
        .expect("daily scheduled run");
    assert_eq!(report.expired_auth_records_removed, 2);
    assert!(
        harness
            .db
            .query_one(
                "SELECT id FROM sessions WHERE id = 'expired-scheduler-session'",
                &[],
            )
            .await
            .expect("session cleanup query")
            .is_none()
    );
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "scheduler fixture diagnostics")]
async fn daily_scheduler_expires_processed_inbound_raw_eml() {
    let harness = support::setup().await;
    let now = harness.state.clock.now_unix();
    let cutoff = now - 31 * 86_400;
    let key = "inbound/expired-scheduler.eml";
    harness
        .state
        .store
        .put(
            key,
            bytes::Bytes::from_static(b"raw email"),
            Some("message/rfc822"),
        )
        .await
        .expect("store raw EML");
    harness
        .db
        .execute(
            "UPDATE messages SET raw_storage_key = ?, received_at = ? WHERE id = 'msg_alice_1'",
            &[SqlValue::from(key), SqlValue::from(cutoff)],
        )
        .await
        .expect("expire raw message");
    harness
        .db
        .execute(
            "INSERT INTO inbound_events (idempotency_key, raw_storage_key, status, attempts, created_at)
             VALUES ('expired-scheduler-event', ?, 'processed', 1, ?)",
            &[SqlValue::from(key), SqlValue::from(cutoff)],
        )
        .await
        .expect("seed completed inbound event");

    let report = run_scheduled(&harness.state, now, "0 3 * * *")
        .await
        .expect("daily scheduled run");

    assert_eq!(report.raw_eml_removed, 1);
    assert!(
        harness
            .state
            .store
            .get(key)
            .await
            .expect("raw EML lookup")
            .is_none()
    );
    assert!(
        harness
            .db
            .query_one(
                "SELECT idempotency_key FROM inbound_events WHERE idempotency_key = 'expired-scheduler-event'",
                &[],
            )
            .await
            .expect("event cleanup query")
            .is_none()
    );
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT raw_storage_key FROM messages WHERE id = 'msg_alice_1'",
                &[]
            )
            .await
            .expect("message key query")
            .expect("message row")
            .opt_text("raw_storage_key")
            .expect("raw storage key"),
        None
    );
}

#[tokio::test]
async fn scheduler_rejects_unsupported_cron() {
    let harness = support::setup().await;
    assert!(
        run_scheduled(&harness.state, harness.state.clock.now_unix(), "* * * * *")
            .await
            .is_err()
    );
}
