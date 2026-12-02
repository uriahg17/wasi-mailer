#![allow(missing_docs)]

use bytes::Bytes;
use gol::db::{Database, SqlValue};
use http::{Method, StatusCode};
use mail_gol::scheduler::run_scheduled;
use mail_gol::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "template route assertions need actionable setup failures"
)]
async fn templates_are_user_scoped_crud_and_html_is_sanitized() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let created = harness
        .app
        .post_json(
            "/api/email-templates",
            &serde_json::json!({
                "name":"Welcome",
                "subject":"Hello {{first_name}}",
                "body_html":"<p>Hello {{first_name}}</p><script>bad()</script>",
                "body_text":"Hello {{first_name}}"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let value: serde_json::Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    assert!(!id.is_empty());

    let listed = harness
        .app
        .get("/api/email-templates", &[("cookie", &alice)])
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(listed.body()).unwrap_or_default();
    assert_eq!(value["templates"][0]["name"], "Welcome");
    assert!(
        !value["templates"][0]["body_html"]
            .as_str()
            .unwrap_or_default()
            .contains("<script")
    );
    let user_id = harness
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("Alice query")
        .expect("Alice exists")
        .text("id")
        .expect("Alice id");
    let actor = mail_gol::repo::find_user_by_id(harness.db.as_ref(), &user_id)
        .await
        .expect("user lookup")
        .expect("Alice is active");
    let backup = mail_gol::backup::export_backup(
        harness.db.as_ref(),
        &actor,
        harness.state.clock.now_unix(),
    )
    .await
    .expect("backup export");
    let templates = backup
        .additional_tables
        .iter()
        .find(|table| table.table == "email_templates")
        .expect("template table included in backup");
    assert_eq!(templates.rows.len(), 1);

    let update_body = serde_json::to_vec(&serde_json::json!({
        "name":"Welcome updated",
        "subject":"Hi",
        "body_html":"<strong>Hi</strong>",
        "body_text":"Hi"
    }))
    .expect("template update JSON");
    let updated = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/email-templates/{id}"),
            &[
                ("cookie", &alice),
                ("origin", "http://localhost:8787"),
                ("content-type", "application/json"),
            ],
            Bytes::from(update_body),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let deleted = harness
        .app
        .request(
            Method::DELETE,
            &format!("/api/email-templates/{id}"),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
            Bytes::new(),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "autosave assertions need actionable setup failures"
)]
async fn draft_autosave_persists_sanitized_rich_text() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let created = harness
        .app
        .post_json(
            "/api/drafts",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["contact@outside.test"],
                "subject":"Autosaved",
                "body_text":"Hello",
                "body_html":"<p>Hello</p><script>bad()</script>"
            }),
            &headers,
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let value: serde_json::Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    let saved = harness
        .db
        .query_one(
            "SELECT m.body_html FROM messages m WHERE m.id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("draft query")
        .expect("draft stored");
    let html = saved
        .opt_text("body_html")
        .expect("html")
        .unwrap_or_default();
    assert!(html.contains("<p>Hello</p>"));
    assert!(!html.contains("<script"));

    let update_body = serde_json::to_vec(&serde_json::json!({
        "mailbox_id":"mb_alice",
        "to":["contact@outside.test"],
        "subject":"Autosaved again",
        "body_text":"Updated",
        "body_html":"<b>Updated</b>"
    }))
    .expect("draft update JSON");
    let updated = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/drafts/{id}"),
            &[
                ("cookie", alice.as_str()),
                ("origin", "http://localhost:8787"),
                ("content-type", "application/json"),
            ],
            Bytes::from(update_body),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "schedule assertions need actionable setup failures"
)]
async fn scheduled_send_dispatches_via_cron_and_undo_cancels_job() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let now = harness.state.clock.now_unix();
    let scheduled_at = now + 60;
    let scheduled = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["scheduled@outside.test"],
                "subject":"Scheduled message",
                "body_text":"Later",
                "body_html":"<p>Later</p><img src=\"cid:inline-image\">",
                "attachments":[
                    {"filename":"notes.txt","content_type":"text/plain","content_id":null,"data_base64":"aGVsbG8="},
                    {"filename":"pixel.png","content_type":"image/png","content_id":"inline-image","data_base64":"aGVsbG8="}
                ],
                "send_at":scheduled_at
            }),
            &headers,
        )
        .await;
    assert_eq!(scheduled.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(scheduled.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    assert_eq!(value["scheduled"], true);
    let folder = harness
        .db
        .query_one(
            "SELECT f.slug FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("folder query")
        .expect("scheduled message");
    assert_eq!(folder.text("slug").expect("folder"), "scheduled");
    let attachments = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM attachments WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("attachment count")
        .expect("attachment row");
    assert_eq!(attachments.i64("count").expect("count"), 2);

    let report = run_scheduled(&harness.state, scheduled_at + 1, "*/5 * * * *")
        .await
        .expect("scheduled dispatch");
    assert_eq!(report.outbound_jobs, 1);
    let sent = harness
        .db
        .query_one(
            "SELECT j.status, f.slug FROM outbound_jobs j
             JOIN messages m ON m.id = j.message_id
             JOIN folders f ON f.id = m.folder_id WHERE j.message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("sent query")
        .expect("sent message");
    assert_eq!(sent.text("status").expect("status"), "sent");
    assert_eq!(sent.text("slug").expect("folder"), "sent");

    let pending = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["undo@outside.test"],
                "subject":"Undo this",
                "body_text":"Not yet"
            }),
            &headers,
        )
        .await;
    assert_eq!(pending.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(pending.body()).unwrap_or_default();
    let pending_id = value["id"].as_str().unwrap_or_default();
    assert_eq!(value["undo_until"], now + 10);
    let cancelled = harness
        .app
        .post_json(
            &format!("/api/outbound/{pending_id}/undo"),
            &serde_json::json!({}),
            &headers,
        )
        .await;
    assert_eq!(cancelled.status(), StatusCode::OK);
    let job = harness
        .db
        .query_one(
            "SELECT status FROM outbound_jobs WHERE message_id = ?",
            &[SqlValue::from(pending_id)],
        )
        .await
        .expect("cancelled query")
        .expect("cancelled job");
    assert_eq!(job.text("status").expect("status"), "cancelled");
}
