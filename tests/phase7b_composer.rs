#![allow(missing_docs)]

use bytes::Bytes;
use http::{Method, StatusCode};
use sha2::Digest;
use wasi_forge::db::{Database, SqlValue};
use wasi_mailer::scheduler::run_scheduled;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "blocked sender routing assertions need actionable setup failures"
)]
async fn blocked_contact_sender_is_filed_in_spam() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let created = harness
        .app
        .post_json(
            "/api/contacts",
            &serde_json::json!({
                "full_name":"Blocked Sender",
                "email":"blocked@outside.test"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let contact: serde_json::Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let contact_id = contact["id"].as_str().unwrap_or_default();
    let blocked = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/contacts/{contact_id}/block"),
            &[
                ("cookie", &alice),
                ("origin", "http://localhost:8787"),
                ("content-type", "application/json"),
            ],
            Bytes::from_static(br#"{"blocked":true}"#),
        )
        .await;
    assert_eq!(blocked.status(), StatusCode::OK);

    let key = "test/blocked-sender.eml";
    harness
        .state
        .store
        .put(
            key,
            Bytes::from_static(
                b"From: Blocked Sender <blocked@outside.test>\r\nTo: alice@example.test\r\nSubject: Unwanted\r\nMessage-ID: <blocked-1@outside.test>\r\n\r\nPlease unsubscribe.",
            ),
            Some("message/rfc822"),
        )
        .await
        .expect("store inbound email");
    let now = harness.state.clock.now_unix();
    let job = wasi_mailer::inbound::InboundJob {
        idempotency_key: "blocked-sender-test".to_owned(),
        envelope_from: "blocked@outside.test".to_owned(),
        envelope_to: DEMO_ALICE_EMAIL.to_owned(),
        raw_storage_key: key.to_owned(),
        received_at: now,
    };
    wasi_mailer::inbound::process_inbound_job_with_resolver_and_secret(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &job,
        Some(harness.resolver.as_ref()),
        &harness.secret_key,
    )
    .await
    .expect("process blocked inbound email");
    let folder = harness
        .db
        .query_one(
            "SELECT f.slug FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.sender_address = 'blocked@outside.test' ORDER BY m.received_at DESC LIMIT 1",
            &[],
        )
        .await
        .expect("blocked message folder query")
        .expect("blocked message");
    assert_eq!(folder.text("slug").expect("folder slug"), "spam");
    let updated_contact = harness
        .db
        .query_one(
            "SELECT is_blocked, last_contacted_at FROM contacts
             WHERE user_id = 'usr_alice' AND email = 'blocked@outside.test'",
            &[],
        )
        .await
        .expect("updated contact query")
        .expect("blocked contact");
    assert!(updated_contact.bool("is_blocked").expect("blocked flag"));
    assert_eq!(
        updated_contact
            .opt_i64("last_contacted_at")
            .expect("last contacted timestamp"),
        Some(now)
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "inbound contact assertions need actionable setup failures"
)]
async fn inbound_sender_is_auto_upserted_with_contact_timestamp() {
    let harness = support::setup().await;
    let key = "test/auto-contact-inbound.eml";
    harness
        .state
        .store
        .put(
            key,
            Bytes::from_static(
                b"From: New Sender <new-sender@outside.test>\r\nTo: alice@example.test\r\nSubject: First contact\r\nMessage-ID: <first-contact@outside.test>\r\n\r\nHello.",
            ),
            Some("message/rfc822"),
        )
        .await
        .expect("store inbound message");
    let now = harness.state.clock.now_unix();
    let job = wasi_mailer::inbound::InboundJob {
        idempotency_key: "auto-contact-inbound".to_owned(),
        envelope_from: "new-sender@outside.test".to_owned(),
        envelope_to: DEMO_ALICE_EMAIL.to_owned(),
        raw_storage_key: key.to_owned(),
        received_at: now,
    };
    wasi_mailer::inbound::process_inbound_job_with_resolver_and_secret(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &job,
        Some(harness.resolver.as_ref()),
        &harness.secret_key,
    )
    .await
    .expect("process inbound message");
    let contact = harness
        .db
        .query_one(
            "SELECT full_name, last_contacted_at FROM contacts
             WHERE user_id = 'usr_alice' AND email = 'new-sender@outside.test'",
            &[],
        )
        .await
        .expect("auto-upserted contact query")
        .expect("auto-upserted inbound sender");
    assert_eq!(
        contact.text("full_name").expect("contact name"),
        "New Sender"
    );
    assert_eq!(
        contact
            .opt_i64("last_contacted_at")
            .expect("last contacted"),
        Some(now)
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "contact synchronization assertions need actionable setup failures"
)]
async fn outbound_recipients_are_upserted_and_recent_emails_are_real_messages() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let response = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["recent-contact@outside.test"],
                "subject":"A real recent email",
                "body_text":"Hello there."
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let sent: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    let message_id = sent["id"].as_str().unwrap_or_default();
    let now = harness.state.clock.now_unix();
    let contact = harness
        .db
        .query_one(
            "SELECT id, last_contacted_at FROM contacts
             WHERE user_id = 'usr_alice' AND email = 'recent-contact@outside.test'",
            &[],
        )
        .await
        .expect("auto-upsert contact query")
        .expect("auto-upserted recipient contact");
    assert_eq!(
        contact
            .opt_i64("last_contacted_at")
            .expect("last contacted"),
        Some(now)
    );
    let contact_id = contact.text("id").expect("contact ID");
    let recent = harness
        .app
        .get(
            &format!("/api/contacts/{contact_id}/recent-emails"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(recent.status(), StatusCode::OK);
    let recent: serde_json::Value = serde_json::from_slice(recent.body()).unwrap_or_default();
    assert_eq!(recent["emails"][0]["id"], message_id);
    assert_eq!(recent["emails"][0]["subject"], "A real recent email");
}

#[tokio::test]
async fn contact_avatar_upload_is_private_and_served_as_an_image() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob = support::login(&harness.app, wasi_mailer::seed::DEMO_BOB_EMAIL).await;
    let created = harness
        .app
        .post_json(
            "/api/contacts",
            &serde_json::json!({"full_name":"Avatar Contact","email":"avatar@outside.test"}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let value: serde_json::Value = serde_json::from_slice(created.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    let avatar = Bytes::from_static(b"\x89PNG\r\n\x1a\navatar");
    let uploaded = harness
        .app
        .request(
            Method::POST,
            &format!("/api/contacts/{id}/avatar"),
            &[
                ("cookie", &alice),
                ("origin", "http://localhost:8787"),
                ("content-type", "image/png"),
            ],
            avatar.clone(),
        )
        .await;
    assert_eq!(uploaded.status(), StatusCode::OK);
    let fetched = harness
        .app
        .get(&format!("/api/contacts/{id}/avatar"), &[("cookie", &alice)])
        .await;
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(fetched.body(), &avatar);
    assert_eq!(
        fetched
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );
    let foreign = harness
        .app
        .get(&format!("/api/contacts/{id}/avatar"), &[("cookie", &bob)])
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
}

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
    let actor = wasi_mailer::repo::find_user_by_id(harness.db.as_ref(), &user_id)
        .await
        .expect("user lookup")
        .expect("Alice is active");
    let backup = wasi_mailer::backup::export_backup(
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
                "body_html":"<p>Hello</p><script>bad()</script>",
                "attachments":[{"filename":"notes.txt","content_type":"text/plain","data_base64":"aGVsbG8="}]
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
    let reopened = harness
        .app
        .get(&format!("/api/drafts/{id}"), &headers)
        .await;
    assert_eq!(reopened.status(), StatusCode::OK);
    let reopened: serde_json::Value = serde_json::from_slice(reopened.body()).unwrap_or_default();
    assert_eq!(reopened["attachments"][0]["data_base64"], "aGVsbG8=");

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
    reason = "tracking endpoint assertions need actionable setup failures"
)]
async fn tracking_pixel_records_anonymous_open_with_trimmed_user_agent() {
    let harness = support::setup().await;
    let message = harness
        .db
        .query_one(
            "SELECT id FROM messages WHERE mailbox_id = 'mb_alice' LIMIT 1",
            &[],
        )
        .await
        .expect("seed message query")
        .expect("seed message");
    let message_id = message.text("id").expect("message id");
    let token = "tracking-test-token";
    let token_hash = hex::encode(sha2::Sha256::digest(token.as_bytes()));
    harness
        .db
        .execute(
            "INSERT INTO message_tracking (message_id, token_hash, created_at) VALUES (?, ?, ?)",
            &[
                SqlValue::from(message_id.as_str()),
                SqlValue::from(token_hash.as_str()),
                SqlValue::from(harness.state.clock.now_unix()),
            ],
        )
        .await
        .expect("tracking token");
    let response = harness
        .app
        .get(
            &format!("/t/{token}.gif"),
            &[("user-agent", "Mozilla/5.0 Chrome/124.0.0.0 Safari/537.36")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.body().starts_with(b"GIF89a"));
    let open = harness
        .db
        .query_one(
            "SELECT user_agent FROM message_opens WHERE message_id = ?",
            &[SqlValue::from(message_id.as_str())],
        )
        .await
        .expect("open query")
        .expect("open recorded");
    assert_eq!(
        open.text("user_agent").expect("trimmed user agent"),
        "Chrome"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "follow-up assertions need actionable setup failures"
)]
async fn due_follow_up_is_resurfaced_in_inbox() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let response = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["follow-up@outside.test"],
                "subject":"Follow up",
                "body_text":"Hello",
                "follow_up_days":1
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    let now = harness.state.clock.now_unix();
    harness
        .db
        .execute(
            "UPDATE outbound_jobs SET status = 'sent' WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("mark sent");
    harness
        .db
        .execute(
            "UPDATE follow_ups SET due_at = ? WHERE message_id = ?",
            &[SqlValue::from(now - 1), SqlValue::from(id)],
        )
        .await
        .expect("make reminder due");
    let report = run_scheduled(&harness.state, now, "*/5 * * * *")
        .await
        .expect("scheduled follow-up");
    assert_eq!(report.follow_ups_triggered, 1);
    let reminder = harness
        .db
        .query_one(
            "SELECT f.slug, fu.status FROM follow_ups fu
         JOIN messages m ON m.id = fu.message_id
         JOIN folders f ON f.id = m.folder_id WHERE fu.message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("follow-up query")
        .expect("reminder");
    assert_eq!(reminder.text("slug").expect("folder"), "inbox");
    assert_eq!(reminder.text("status").expect("status"), "triggered");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "unsubscribe route assertions need actionable setup failures"
)]
async fn one_click_unsubscribe_uses_mock_http_transport() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let message = harness
        .db
        .query_one(
            "SELECT id FROM messages WHERE mailbox_id = 'mb_alice' LIMIT 1",
            &[],
        )
        .await
        .expect("seed message")
        .expect("message exists");
    let message_id = message.text("id").expect("message id");
    let key = format!("test/unsubscribe/{message_id}.eml");
    let raw = Bytes::from_static(
        b"From: News <news@example.test>\r\nList-Unsubscribe: <https://unsubscribe.example.test/u/1>, <mailto:leave@example.test>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nHello",
    );
    harness
        .state
        .store
        .put(&key, raw, Some("message/rfc822"))
        .await
        .expect("store message source");
    harness
        .db
        .execute(
            "UPDATE messages SET raw_storage_key = ? WHERE id = ?",
            &[
                SqlValue::from(key.as_str()),
                SqlValue::from(message_id.as_str()),
            ],
        )
        .await
        .expect("update raw storage key");
    let response = harness
        .app
        .post_json(
            &format!("/api/messages/{message_id}/unsubscribe"),
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    assert_eq!(value["ok"], true);
    let reader = harness
        .app
        .get(&format!("/messages/{message_id}"), &[("cookie", &alice)])
        .await;
    assert_eq!(reader.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(reader.body()).contains("Unsubscribe"));
    let thread = harness
        .app
        .get(
            &format!("/api/messages/{message_id}/thread"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(thread.status(), StatusCode::OK);
    let thread: serde_json::Value = serde_json::from_slice(thread.body()).unwrap_or_default();
    assert!(
        !thread["messages"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "Sent tracking-chip assertions need actionable setup failures"
)]
async fn sent_list_renders_open_tracking_count_and_last_open_time() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let response = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["opened@outside.test"],
                "subject":"Open tracking chip",
                "body_text":"Hello",
                "track_opens":true
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    let now = harness.state.clock.now_unix();
    for opened_at in [now - 3_600, now - 120] {
        harness
            .db
            .execute(
                "INSERT INTO message_opens (id, message_id, opened_at, user_agent)
                 VALUES (?, ?, ?, 'Chrome')",
                &[
                    SqlValue::from(format!("open-{opened_at}")),
                    SqlValue::from(id),
                    SqlValue::from(opened_at),
                ],
            )
            .await
            .expect("record open");
    }

    let sent = harness
        .app
        .get("/sent?mailbox_id=mb_alice", &[("cookie", &alice)])
        .await;
    assert_eq!(sent.status(), StatusCode::OK);
    let html = String::from_utf8_lossy(sent.body());
    assert!(html.contains("Opened 2×"));
    assert!(html.contains(&format!("data-ts=\"{}\"", now - 120)));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "mailto unsubscribe assertions need actionable setup failures"
)]
async fn unsubscribe_returns_mailto_fallback_without_one_click_post() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let message = harness
        .db
        .query_one(
            "SELECT id FROM messages WHERE mailbox_id = 'mb_alice' LIMIT 1",
            &[],
        )
        .await
        .expect("seed message query")
        .expect("seed message");
    let message_id = message.text("id").expect("message id");
    let key = format!("test/unsubscribe-mailto/{message_id}.eml");
    harness
        .state
        .store
        .put(
            &key,
            Bytes::from_static(
                b"From: News <news@example.test>\r\nList-Unsubscribe: <mailto:leave@example.test?subject=unsubscribe>\r\n\r\nHello",
            ),
            Some("message/rfc822"),
        )
        .await
        .expect("store message source");
    harness
        .db
        .execute(
            "UPDATE messages SET raw_storage_key = ? WHERE id = ?",
            &[
                SqlValue::from(key.as_str()),
                SqlValue::from(message_id.as_str()),
            ],
        )
        .await
        .expect("update raw storage key");

    let response = harness
        .app
        .post_json(
            &format!("/api/messages/{message_id}/unsubscribe"),
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    assert_eq!(
        value["mailto"],
        "mailto:leave@example.test?subject=unsubscribe"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "same-thread reply assertions need actionable setup failures"
)]
async fn inbound_reply_in_same_thread_clears_follow_up() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let sent = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["reply@outside.test"],
                "subject":"Awaiting a reply",
                "body_text":"Please reply",
                "follow_up_days":1
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(sent.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(sent.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    let outbound = harness
        .db
        .query_one(
            "SELECT rfc_message_id, thread_id FROM messages WHERE id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("outbound message query")
        .expect("outbound message");
    let rfc_message_id = outbound
        .opt_text("rfc_message_id")
        .expect("RFC message ID")
        .expect("outbound RFC message ID");
    let raw_storage_key = format!("test/inbound-reply/{id}.eml");
    let raw = format!(
        "From: Reply Sender <reply@outside.test>\r\n\
         To: {DEMO_ALICE_EMAIL}\r\n\
         Subject: Re: Awaiting a reply\r\n\
         Message-ID: <reply-{id}@outside.test>\r\n\
         In-Reply-To: {rfc_message_id}\r\n\
         References: {rfc_message_id}\r\n\
         \r\nThanks for the message."
    );
    harness
        .state
        .store
        .put(&raw_storage_key, Bytes::from(raw), Some("message/rfc822"))
        .await
        .expect("store inbound reply");

    let now = harness.state.clock.now_unix() + 30;
    let job = wasi_mailer::inbound::InboundJob {
        idempotency_key: format!("same-thread-reply-{id}"),
        envelope_from: "reply@outside.test".to_owned(),
        envelope_to: DEMO_ALICE_EMAIL.to_owned(),
        raw_storage_key,
        received_at: now,
    };
    wasi_mailer::inbound::process_inbound_job_with_resolver_and_secret(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &job,
        Some(harness.resolver.as_ref()),
        &harness.secret_key,
    )
    .await
    .expect("process inbound reply");

    let follow_up = harness
        .db
        .query_one(
            "SELECT status FROM follow_ups WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("follow-up status query")
        .expect("follow-up row");
    assert_eq!(follow_up.text("status").expect("status"), "replied");
    let inbound = harness
        .db
        .query_one(
            "SELECT thread_id FROM messages WHERE sender_address = 'reply@outside.test'
             ORDER BY received_at DESC LIMIT 1",
            &[],
        )
        .await
        .expect("inbound thread query")
        .expect("inbound message");
    assert_eq!(
        inbound.text("thread_id").expect("inbound thread"),
        outbound.text("thread_id").expect("outbound thread")
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "immediate dispatch assertions need actionable setup failures"
)]
async fn post_undo_send_dispatches_without_waiting_for_cron() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [
        ("cookie", alice.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let prefs = harness
        .app
        .request(
            Method::PUT,
            "/api/settings/preferences",
            &[
                ("cookie", alice.as_str()),
                ("origin", "http://localhost:8787"),
                ("content-type", "application/json"),
            ],
            Bytes::from_static(br#"{"undo_send_seconds":0}"#),
        )
        .await;
    assert_eq!(prefs.status(), StatusCode::OK);
    let response = harness
        .app
        .post_json(
            "/api/messages/send",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "to":["immediate@outside.test"],
                "subject":"Immediate",
                "body_text":"Ready"
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap_or_default();
    let id = value["id"].as_str().unwrap_or_default();
    for _ in 0..100 {
        let job = harness
            .db
            .query_one(
                "SELECT status FROM outbound_jobs WHERE message_id = ?",
                &[SqlValue::from(id)],
            )
            .await
            .expect("job query")
            .expect("job exists");
        if job.text("status").expect("job status") == "sent" {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let job = harness
        .db
        .query_one(
            "SELECT status FROM outbound_jobs WHERE message_id = ?",
            &[SqlValue::from(id)],
        )
        .await
        .expect("final job query")
        .expect("job exists");
    assert_eq!(
        job.text("status").expect("job status"),
        "sent",
        "outbound job did not dispatch immediately"
    );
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
