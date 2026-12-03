//! Durable outbound queue, retry, retry API, and delivery status coverage.

#![allow(missing_docs)]

use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::mail::{OutboundEmail, SendReceipt};
use wasi_mailer::outbound::process_outbound_job;
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

struct FailingResolver;

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransportResolver for FailingResolver {
    async fn send_for_domain(
        &self,
        _sender_domain: &str,
        _email: OutboundEmail,
    ) -> Result<SendReceipt> {
        Err(ForgeError::BadRequest("mock delivery failure".to_owned()))
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "outbound job assertions need clear setup diagnostics"
)]
async fn send_queues_jobs_and_successful_worker_updates_sent_chips() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let accepted = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["recipient@outside.test"],
                "subject":"Queued delivery",
                "body_text":"queued"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let sent: serde_json::Value = serde_json::from_slice(accepted.body()).unwrap_or_default();
    let id = sent["id"].as_str().unwrap_or_default();
    assert_eq!(sent["status"], "queued");
    assert!(!id.is_empty());
    let job = harness
        .db
        .query_one(
            "SELECT status, attempts FROM outbound_jobs WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("job lookup")
        .expect("job is durable");
    assert_eq!(job.text("status").expect("status"), "queued");
    assert_eq!(job.i64("attempts").expect("attempts"), 0);

    let now = sent["undo_until"]
        .as_i64()
        .unwrap_or(1_764_690_000)
        .saturating_add(1);
    assert_eq!(
        process_outbound_job(
            harness.db.as_ref(),
            harness.state.store.as_ref(),
            harness.resolver.as_ref(),
            id,
            now,
        )
        .await
        .expect("memory delivery"),
        "sent"
    );
    let completed = harness
        .db
        .query_one(
            "SELECT provider_message_id FROM outbound_jobs WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("completed job lookup")
        .expect("job exists");
    assert!(
        !completed
            .opt_text("provider_message_id")
            .expect("provider receipt")
            .unwrap_or_default()
            .is_empty()
    );
    let list = harness
        .app
        .get("/inbox?folder=sent", &[("cookie", &alice)])
        .await;
    assert_eq!(list.status(), StatusCode::OK);
    let list_html = String::from_utf8_lossy(list.body());
    assert!(list_html.contains("delivery-status-chip sent"));
    assert!(list_html.contains(">Sent</span>"));
    let reader = harness
        .app
        .get(&format!("/messages/{id}"), &[("cookie", &alice)])
        .await;
    assert_eq!(reader.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(reader.body()).contains("delivery-status-banner sent"));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "retry schedule assertions need clear setup diagnostics"
)]
async fn retry_backoff_dead_letters_then_retry_endpoint_requeues_scoped_message() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let accepted = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["recipient@outside.test"],
                "subject":"Retry schedule",
                "body_text":"retry"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let sent: serde_json::Value = serde_json::from_slice(accepted.body()).unwrap_or_default();
    let id = sent["id"].as_str().unwrap_or_default();
    let base = 1_764_690_000_i64;
    let dispatch_at = sent["undo_until"]
        .as_i64()
        .unwrap_or(base)
        .saturating_add(1);
    let backoff = [60_i64, 300, 1_800, 7_200, 21_600];
    let mut due = dispatch_at;
    for attempt in 1_u32..=6 {
        assert_eq!(
            process_outbound_job(
                harness.db.as_ref(),
                harness.state.store.as_ref(),
                &FailingResolver,
                id,
                due,
            )
            .await
            .expect("failed delivery is persisted"),
            if attempt == 6 { "failed" } else { "queued" }
        );
        let job = harness
            .db
            .query_one(
                "SELECT status, attempts, last_error, next_attempt_at
                 FROM outbound_jobs WHERE message_id = ?",
                &[SqlValue::from(id)],
            )
            .await
            .expect("job lookup")
            .expect("job exists");
        assert_eq!(job.i64("attempts").expect("attempts"), i64::from(attempt));
        assert_eq!(
            job.text("status").expect("status"),
            if attempt == 6 { "failed" } else { "queued" }
        );
        assert!(
            !job.opt_text("last_error")
                .expect("error")
                .unwrap_or_default()
                .is_empty()
        );
        if attempt <= 5 {
            due += backoff[usize::try_from(attempt - 1).unwrap_or(0)];
            assert_eq!(
                job.opt_i64("next_attempt_at").expect("next retry"),
                Some(due)
            );
        } else {
            assert_eq!(job.opt_i64("next_attempt_at").expect("dead letter"), None);
        }
    }

    let forbidden = harness
        .app
        .request(
            Method::POST,
            &format!("/api/outbound/{id}/retry"),
            &[("cookie", &bob), ("origin", "http://localhost:8787")],
            Bytes::new(),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::NOT_FOUND);
    let retried = harness
        .app
        .request(
            Method::POST,
            &format!("/api/outbound/{id}/retry"),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
            Bytes::new(),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::ACCEPTED);
    let job = harness
        .db
        .query_one(
            "SELECT status, attempts, last_error, next_attempt_at
             FROM outbound_jobs WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("job lookup")
        .expect("job exists");
    assert_eq!(job.text("status").expect("status"), "queued");
    assert_eq!(job.i64("attempts").expect("attempts"), 0);
    assert_eq!(job.opt_text("last_error").expect("error"), None);
    assert_eq!(job.opt_i64("next_attempt_at").expect("due"), Some(base));
}
