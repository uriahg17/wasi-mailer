//! Milestone C end-to-end tests: MIME ingestion, `mail-parser`, routing rules, idempotency, retries.

#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, SqlValue, run_migrations};
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::queue::{MemoryQueue, QueueProducer};
use wasi_forge::storage::{MemoryObjectStore, ObjectStore};
use wasi_mailer::access::{MailboxPermission, resolve_mailbox_scope};
use wasi_mailer::import::process_import_job_chunk;
use wasi_mailer::inbound::{
    INBOUND_QUEUE_NAME, InboundConsumer, InboundJob, ingest_raw_email,
    process_inbound_job_with_transport,
};
use wasi_mailer::repo::{MailView, get_attachment, get_message_detail, list_messages};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::seed_demo_data;

const MULTIPART_RAW_EML: &[u8] = concat!(
    "From: External Sender <ext@sender.test>\r\n",
    "To: alice@example.test\r\n",
    "Subject: Re: Q4 Architecture Notes (with attachment)\r\n",
    "Message-ID: <reply-99@sender.test>\r\n",
    "In-Reply-To: <m1@example.test>\r\n",
    "MIME-Version: 1.0\r\n",
    "Content-Type: multipart/mixed; boundary=\"B1\"\r\n",
    "\r\n",
    "--B1\r\n",
    "Content-Type: multipart/alternative; boundary=\"B2\"\r\n",
    "\r\n",
    "--B2\r\n",
    "Content-Type: text/plain; charset=utf-8\r\n",
    "\r\n",
    "Plain text reply body.\r\n",
    "--B2\r\n",
    "Content-Type: text/html; charset=utf-8\r\n",
    "\r\n",
    "<p>HTML <b>reply</b></p><script>evil()</script><img src=\"https://track.test/p.png\">\r\n",
    "--B2--\r\n",
    "--B1\r\n",
    "Content-Type: text/plain; name=\"notes.txt\"\r\n",
    "Content-Disposition: attachment; filename=\"notes.txt\"\r\n",
    "\r\n",
    "Inbound attachment content\r\n",
    "--B1--\r\n",
)
.as_bytes();

async fn setup() -> (Arc<SqliteDatabase>, Arc<MemoryObjectStore>, MemoryQueue) {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;
    (db, store, MemoryQueue::new())
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn inbound_rules_archive_and_star_matching_messages() {
    let (db, store, _) = setup().await;
    let user = db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from("alice@example.test")],
        )
        .await
        .expect("query Alice")
        .expect("Alice exists");
    let user_id = user.text("id").expect("read Alice ID");
    db.execute(
        "INSERT INTO inbox_rules
         (id, user_id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json, created_at, updated_at)
         VALUES ('rule-inbound-test', ?, 'mb_alice', 'Urgent archive', 1, 10, 'all',
                 '[{\"field\":\"subject\",\"op\":\"contains\",\"value\":\"urgent\"}]',
                 '[{\"kind\":\"skip_inbox\",\"value\":\"\"},{\"kind\":\"star\",\"value\":\"\"}]', 1, 1)",
        &[SqlValue::from(user_id.as_str())],
    )
    .await
    .expect("create inbox rule");
    let raw = b"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: Urgent update\r\nMessage-ID: <rule-test@outside.test>\r\n\r\nPlease review.";
    store
        .put(
            "inbound/rule-test.eml",
            Bytes::from_static(raw),
            Some("message/rfc822"),
        )
        .await
        .expect("store raw message");
    let job = InboundJob {
        idempotency_key: "rule-test".to_owned(),
        envelope_from: "sender@outside.test".to_owned(),
        envelope_to: "alice@example.test".to_owned(),
        raw_storage_key: "inbound/rule-test.eml".to_owned(),
        received_at: 1_764_675_000,
    };
    process_inbound_job_with_transport(db.as_ref(), store.as_ref(), &job, None)
        .await
        .expect("process inbound message");
    let message = db
        .query_one(
            "SELECT f.slug, m.is_starred FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.rfc_message_id = ?",
            &[SqlValue::from("<rule-test@outside.test>")],
        )
        .await
        .expect("query processed message")
        .expect("message was stored");
    assert_eq!(message.text("slug").expect("folder slug"), "archive");
    assert!(message.bool("is_starred").expect("star flag"));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn import_chunks_resume_after_cancel_and_skip_duplicate_message_ids() {
    let (db, store, _) = setup().await;
    let raw_mbox = concat!(
        "From sender@outside.test Thu Jan  1 00:00:00 2025\r\n",
        "From: sender@outside.test\r\nTo: alice@example.test\r\n",
        "Subject: First imported message\r\nMessage-ID: <same-import-id@outside.test>\r\n\r\n",
        "First body.\r\n",
        "From sender@outside.test Thu Jan  1 00:00:01 2025\r\n",
        "From: sender@outside.test\r\nTo: alice@example.test\r\n",
        "Subject: Duplicate imported message\r\nMessage-ID: <same-import-id@outside.test>\r\n\r\n",
        "Duplicate body.\r\n",
    );
    store
        .put(
            "import-jobs/import-test/source",
            Bytes::from(raw_mbox.as_bytes().to_vec()),
            Some("application/mbox"),
        )
        .await
        .expect("save import source");
    db.execute(
        "INSERT INTO import_jobs
         (id, user_id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, created_at, updated_at)
         VALUES ('import-test', 'usr_alice', 'mb_alice', 'mbox', 'queued', 'mail.mbox', 0, NULL, 0, 2, 0, 0, 1, 1)",
        &[],
    )
    .await
    .expect("create import job");

    let first = process_import_job_chunk(db.as_ref(), store.as_ref(), "import-test", 1)
        .await
        .expect("process first chunk");
    assert_eq!(first.status, "processing");
    assert_eq!(first.progress, 50);
    assert_eq!(first.imported, 1);
    assert_eq!(first.skipped, 0);
    let offset = db
        .query_one(
            "SELECT cursor_bytes FROM import_jobs WHERE id = 'import-test'",
            &[],
        )
        .await
        .expect("read byte cursor")
        .expect("import job")
        .i64("cursor_bytes")
        .expect("byte cursor");
    assert!(offset > 0 && offset < raw_mbox.len() as i64);
    db.execute(
        "UPDATE import_jobs SET status = 'cancelled' WHERE id = 'import-test'",
        &[],
    )
    .await
    .expect("cancel import job");
    let cancelled = process_import_job_chunk(db.as_ref(), store.as_ref(), "import-test", 1)
        .await
        .expect("read cancelled job");
    assert_eq!(cancelled.status, "cancelled");
    db.execute(
        "UPDATE import_jobs SET status = 'queued' WHERE id = 'import-test'",
        &[],
    )
    .await
    .expect("resume import job");
    let resumed = process_import_job_chunk(db.as_ref(), store.as_ref(), "import-test", 1)
        .await
        .expect("process resumed chunk");
    assert_eq!(resumed.status, "completed");
    assert_eq!(resumed.progress, 100);
    assert_eq!(resumed.imported, 1);
    assert_eq!(resumed.skipped, 1);
    let count = db
        .query_one(
            "SELECT COUNT(*) AS count FROM messages WHERE mailbox_id = 'mb_alice' AND rfc_message_id = '<same-import-id@outside.test>'",
            &[],
        )
        .await
        .expect("query imported duplicate")
        .expect("count row")
        .i64("count")
        .expect("count");
    assert_eq!(count, 1);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "fixture failures need contextual test diagnostics"
)]
async fn auto_reply_sends_once_per_window_and_skips_automated_mail() {
    let (db, store, _) = setup().await;
    let transport = MemoryMailTransport::new();
    db.execute(
        "INSERT INTO auto_replies
         (mailbox_id, enabled, subject, body_text, once_per_days, updated_at)
         VALUES ('mb_alice', 1, 'Out of office', 'I will reply soon.', 4, 1764675000)",
        &[],
    )
    .await
    .expect("enable auto-reply");

    async fn deliver(
        db: &SqliteDatabase,
        store: &MemoryObjectStore,
        transport: &MemoryMailTransport,
        id: &str,
        sender: &str,
        extra_headers: &str,
    ) {
        let raw = format!(
            "From: Sender <{sender}>\r\nTo: alice@example.test\r\nSubject: message {id}\r\nMessage-ID: <{id}@sender.test>\r\n{extra_headers}\r\nbody\r\n"
        );
        let raw_storage_key = format!("inbound/settings-auto-reply-{id}.eml");
        store
            .put(&raw_storage_key, Bytes::from(raw), Some("message/rfc822"))
            .await
            .expect("store inbound message");
        let job = InboundJob {
            idempotency_key: format!("settings-auto-reply-{id}"),
            envelope_from: sender.to_owned(),
            envelope_to: "alice@example.test".to_owned(),
            raw_storage_key,
            received_at: 1_764_675_000,
        };
        process_inbound_job_with_transport(db, store, &job, Some(transport))
            .await
            .expect("process inbound message");
    }

    deliver(
        db.as_ref(),
        store.as_ref(),
        &transport,
        "first",
        "sender@outside.test",
        "",
    )
    .await;
    deliver(
        db.as_ref(),
        store.as_ref(),
        &transport,
        "second",
        "sender@outside.test",
        "",
    )
    .await;
    assert_eq!(
        transport.sent_messages().expect("sent mail").len(),
        1,
        "one sender should receive at most one reply during the repeat window"
    );

    for (id, sender, header) in [
        (
            "list",
            "list-member@outside.test",
            "List-Id: <updates.example.test>\r\n",
        ),
        ("bulk", "bulk-member@outside.test", "Precedence: bulk\r\n"),
        (
            "auto",
            "automated@outside.test",
            "Auto-Submitted: auto-generated\r\n",
        ),
    ] {
        deliver(db.as_ref(), store.as_ref(), &transport, id, sender, header).await;
    }
    assert_eq!(
        transport.sent_messages().expect("sent mail").len(),
        1,
        "list, bulk, and auto-submitted messages must not trigger replies"
    );
}

#[tokio::test]
async fn inbound_mime_parse_threading_attachments_and_idempotency() {
    let (db, store, queue) = setup().await;
    let consumer = InboundConsumer::new(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&store) as Arc<dyn ObjectStore>,
    );

    // Ingest same raw email twice -> second delivery must be idempotent no-op
    let job1 = ingest_raw_email(
        store.as_ref(),
        &queue,
        "ext@sender.test",
        "alice@example.test",
        Bytes::from_static(MULTIPART_RAW_EML),
        1_764_675_000,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());

    let job2 = ingest_raw_email(
        store.as_ref(),
        &queue,
        "ext@sender.test",
        "alice@example.test",
        Bytes::from_static(MULTIPART_RAW_EML),
        1_764_675_001,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(job1.idempotency_key, job2.idempotency_key);

    let report = queue
        .drain_with(&consumer, 3)
        .await
        .ok()
        .unwrap_or_default();
    assert_eq!(
        report.acked,
        2,
        "inbound queue report: {report:?}, dead letters: {:?}",
        queue.dead_letters()
    );
    assert_eq!(report.dead_lettered, 0);

    // Alice's inbox should have ONLY ONE new message (2 total in mb_alice inbox: seed + inbound)
    let scope = resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly)
        .await
        .ok()
        .unwrap_or_else(|| unreachable!());
    let page = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        1_764_676_001,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(page.total, 2);

    let newest = &page.items[0];
    assert_eq!(newest.thread_id, "thr_1");
    assert_eq!(newest.attachment_count, 1);

    let detail = get_message_detail(db.as_ref(), &scope, &newest.id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| unreachable!());
    let html = detail.body_html_sanitized.as_deref().unwrap_or("");
    assert!(html.contains("<b>reply</b>"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("track.test"));

    let att_rec = get_attachment(db.as_ref(), &scope, &detail.attachments[0].id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(att_rec.meta.filename, "notes.txt");
    let att_obj = store
        .get(&att_rec.storage_key)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        att_obj.bytes.as_ref().trim_ascii(),
        b"Inbound attachment content"
    );
}

#[tokio::test]
async fn routing_rules_move_star_mark_read_and_reject() {
    let (db, store, queue) = setup().await;
    let consumer = InboundConsumer::new(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&store) as Arc<dyn ObjectStore>,
    );

    // Rule 1: messages with subject containing "newsletter" -> move to archive + mark_read
    let _ = db
        .execute(
            "INSERT INTO routing_rules (id, domain_id, mailbox_id, match_field, match_value, action, action_value, priority, enabled)
             VALUES ('r1', 'dom_demo', 'mb_alice', 'subject', 'newsletter', 'move_folder', 'archive', 10, 1)",
            &[],
        )
        .await;
    let _ = db
        .execute(
            "INSERT INTO routing_rules (id, domain_id, mailbox_id, match_field, match_value, action, action_value, priority, enabled)
             VALUES ('r2', 'dom_demo', 'mb_alice', 'subject', 'newsletter', 'mark_read', NULL, 20, 1)",
            &[],
        )
        .await;
    // Rule 2: sender "spammer@bad.test" -> reject
    let _ = db
        .execute(
            "INSERT INTO routing_rules (id, domain_id, mailbox_id, match_field, match_value, action, action_value, priority, enabled)
             VALUES ('r3', 'dom_demo', NULL, 'sender', 'spammer@bad.test', 'reject', NULL, 5, 1)",
            &[],
        )
        .await;

    let newsletter_eml = b"From: News <news@digest.test>\r\nTo: alice@example.test\r\nSubject: Weekly Newsletter\r\n\r\nHello!";
    let _ = ingest_raw_email(
        store.as_ref(),
        &queue,
        "news@digest.test",
        "alice@example.test",
        Bytes::from_static(newsletter_eml),
        1_764_676_000,
    )
    .await;

    let spam_eml = b"From: Spammer <spammer@bad.test>\r\nTo: alice@example.test\r\nSubject: Free money\r\n\r\nClick!";
    let _ = ingest_raw_email(
        store.as_ref(),
        &queue,
        "spammer@bad.test",
        "alice@example.test",
        Bytes::from_static(spam_eml),
        1_764_676_001,
    )
    .await;

    let report = queue
        .drain_with(&consumer, 3)
        .await
        .ok()
        .unwrap_or_default();
    assert_eq!(
        report.acked,
        2,
        "routing queue report: {report:?}, dead letters: {:?}",
        queue.dead_letters()
    );

    let scope = resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly)
        .await
        .ok()
        .unwrap_or_else(|| unreachable!());
    // Archive now has seed (1) + newsletter (1) = 2; newsletter is marked read
    let archive = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Archived,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        1_764_676_001,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(archive.total, 2);
    assert_eq!(archive.items[0].subject, "Weekly Newsletter");
    assert!(archive.items[0].is_read);

    // Rejected spam is NOT in inbox
    let inbox = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Inbox,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        1_764_676_001,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(inbox.total, 1);
}

#[tokio::test]
async fn inbound_spam_signals_file_to_spam_and_persist_score() {
    let (db, store, queue) = setup().await;
    let consumer = InboundConsumer::new(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&store) as Arc<dyn ObjectStore>,
    );
    for (index, subject, spam_headers) in [
        (1, "Flagged spam", "X-Spam-Flag: YES\r\n"),
        (
            2,
            "Spam status",
            "X-Spam-Status: Yes, score=6.7\r\nX-Spam-Score: 6.7\r\n",
        ),
        (
            3,
            "DMARC failure",
            "Authentication-Results: mx.test; dmarc=fail\r\n",
        ),
    ] {
        let raw = format!(
            "From: Spam Sender <spam{index}@sender.test>\r\nTo: alice@example.test\r\nSubject: {subject}\r\n{spam_headers}\r\nUnsolicited message.\r\n"
        );
        let _ = ingest_raw_email(
            store.as_ref(),
            &queue,
            &format!("spam{index}@sender.test"),
            "alice@example.test",
            Bytes::from(raw),
            1_764_678_000 + index,
        )
        .await;
    }
    let report = queue
        .drain_with(&consumer, 3)
        .await
        .ok()
        .unwrap_or_default();
    assert_eq!(report.acked, 3);
    assert_eq!(report.dead_lettered, 0);

    let scope = resolve_mailbox_scope(db.as_ref(), "usr_alice", MailboxPermission::ReadOnly)
        .await
        .ok()
        .unwrap_or_else(|| unreachable!());
    let spam = list_messages(
        db.as_ref(),
        &scope,
        &MailView::Spam,
        Some("mb_alice"),
        wasi_forge::PageRequest::default(),
        1_764_680_000,
    )
    .await
    .ok()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(
        spam.total,
        5,
        "spam subjects: {:?}",
        spam.items
            .iter()
            .map(|message| message.subject.as_str())
            .collect::<Vec<_>>()
    );
    let scored = db
        .query_one(
            "SELECT spam_score FROM messages WHERE subject = 'Spam status'",
            &[],
        )
        .await
        .ok()
        .flatten()
        .and_then(|row| row.opt_i64("spam_score").ok().flatten());
    assert_eq!(scored, Some(6));
}

#[tokio::test]
async fn unknown_recipient_dead_letters_and_missing_object_retries() {
    let (db, store, queue) = setup().await;
    let consumer = InboundConsumer::new(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&store) as Arc<dyn ObjectStore>,
    );

    // Unknown recipient -> immediate dead letter
    let _ = ingest_raw_email(
        store.as_ref(),
        &queue,
        "ext@sender.test",
        "nobody@example.test",
        Bytes::from_static(
            b"From: ext@sender.test\r\nTo: nobody@example.test\r\nSubject: Hi\r\n\r\nBody",
        ),
        1_764_677_000,
    )
    .await;

    // Job pointing to missing object -> retries up to max_attempts then dead-letters
    let missing_job = InboundJob {
        idempotency_key: "missing_key_1".to_owned(),
        envelope_from: "ext@sender.test".to_owned(),
        envelope_to: "alice@example.test".to_owned(),
        raw_storage_key: "inbound/does-not-exist.eml".to_owned(),
        received_at: 1_764_677_001,
    };
    let payload = serde_json::to_vec(&missing_job).unwrap_or_default();
    let _ = queue
        .enqueue(
            INBOUND_QUEUE_NAME,
            Bytes::from(payload),
            Some("missing_key_1"),
        )
        .await;

    let report = queue
        .drain_with(&consumer, 3)
        .await
        .ok()
        .unwrap_or_default();
    assert_eq!(report.acked, 0);
    assert_eq!(report.retried, 2);
    assert_eq!(report.dead_lettered, 2);
    assert_eq!(queue.dead_letters().unwrap_or_default().len(), 2);

    // Unused import check prevention
    let _ = SqlValue::Null;
}
