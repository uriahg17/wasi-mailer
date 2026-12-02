//! Inbound MIME ingestion (`mail-parser`), routing rules, idempotent queue consumer, and retries.

use std::sync::Arc;

use bytes::Bytes;
use gol::auth::password::{generate_opaque_token, hash_token_sha256};
use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result};
use gol::queue::{QueueConsumer, QueueMessage, QueueOutcome, QueueProducer};
use gol::storage::ObjectStore;
use mail_parser::{HeaderValue, MessageParser, MimeHeaders};
use serde::{Deserialize, Serialize};

use crate::threading::resolve_thread_id;

/// Maximum accepted raw inbound email size (25 MiB).
pub const MAX_INBOUND_EMAIL_BYTES: usize = 25 * 1024 * 1024;

/// Logical queue name for inbound email processing.
pub const INBOUND_QUEUE_NAME: &str = "inbound";

/// Queue job payload produced on raw email receipt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboundJob {
    /// Deterministic SHA-256 idempotency key for safe at-least-once processing.
    pub idempotency_key: String,
    /// SMTP envelope sender.
    pub envelope_from: String,
    /// SMTP envelope recipient.
    pub envelope_to: String,
    /// Object storage key containing the raw RFC 5322 `.eml` bytes.
    pub raw_storage_key: String,
    /// Receipt timestamp (Unix seconds).
    pub received_at: i64,
}

/// Persists raw `.eml` bytes into `store` and enqueues an [`InboundJob`] onto `queue`.
pub async fn ingest_raw_email(
    store: &dyn ObjectStore,
    queue: &dyn QueueProducer,
    envelope_from: &str,
    envelope_to: &str,
    raw_bytes: Bytes,
    now_unix: i64,
) -> Result<InboundJob> {
    if raw_bytes.len() > MAX_INBOUND_EMAIL_BYTES {
        return Err(GolError::PayloadTooLarge {
            max_bytes: MAX_INBOUND_EMAIL_BYTES,
        });
    }

    let recipient = envelope_to.trim().to_ascii_lowercase();
    let sender = envelope_from.trim().to_ascii_lowercase();
    let hash_input = format!(
        "{recipient}\0{}\0{}",
        raw_bytes.len(),
        hash_token_sha256(&String::from_utf8_lossy(&raw_bytes))
    );
    let idempotency_key = hash_token_sha256(&hash_input);
    let raw_storage_key = format!("inbound/{idempotency_key}.eml");

    store
        .put(&raw_storage_key, raw_bytes, Some("message/rfc822"))
        .await?;

    let job = InboundJob {
        idempotency_key: idempotency_key.clone(),
        envelope_from: sender,
        envelope_to: recipient,
        raw_storage_key,
        received_at: now_unix,
    };
    let payload = serde_json::to_vec(&job)
        .map_err(|e| GolError::Internal(format!("serialize inbound job failed: {e}")))?;
    queue
        .enqueue(
            INBOUND_QUEUE_NAME,
            Bytes::from(payload),
            Some(&idempotency_key),
        )
        .await?;

    Ok(job)
}

#[derive(Debug)]
struct RoutingDecision {
    folder_slug: String,
    is_starred: bool,
    is_read: bool,
    rejected: bool,
}

fn raw_header_value(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let mut value: Option<String> = None;
    let mut matching_header = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if matching_header && let Some(current) = value.as_mut() {
                current.push(' ');
                current.push_str(line.trim());
            }
        } else if let Some((header, content)) = line.split_once(':') {
            matching_header = header.trim().eq_ignore_ascii_case(name);
            if matching_header {
                value = Some(content.trim().to_owned());
            }
        }
    }
    value
}

fn authentication_results(header: Option<&str>) -> serde_json::Value {
    let header = header.unwrap_or("").to_ascii_lowercase();
    let result = |method: &str| {
        header
            .split(';')
            .flat_map(str::split_whitespace)
            .find_map(|part| part.strip_prefix(&format!("{method}=")))
            .filter(|status| matches!(*status, "pass" | "fail" | "softfail" | "neutral" | "none"))
            .unwrap_or("none")
    };
    serde_json::json!({
        "spf": result("spf"),
        "dkim": result("dkim"),
        "dmarc": result("dmarc"),
    })
}

async fn evaluate_routing_rules(
    db: &dyn Database,
    domain_id: &str,
    mailbox_id: &str,
    sender_address: &str,
    recipient_address: &str,
    subject: &str,
) -> Result<RoutingDecision> {
    let mut decision = RoutingDecision {
        folder_slug: "inbox".to_owned(),
        is_starred: false,
        is_read: false,
        rejected: false,
    };

    let rows = db
        .query(
            "SELECT match_field, match_value, action, action_value
             FROM routing_rules
             WHERE enabled = 1
               AND (mailbox_id = ? OR (mailbox_id IS NULL AND domain_id = ?))
             ORDER BY priority ASC, id ASC",
            &[SqlValue::from(mailbox_id), SqlValue::from(domain_id)],
        )
        .await?;

    let sender_lc = sender_address.to_ascii_lowercase();
    let recipient_lc = recipient_address.to_ascii_lowercase();
    let subject_lc = subject.to_ascii_lowercase();

    for row in rows {
        let field = row.text("match_field")?;
        let needle = row.text("match_value")?.to_ascii_lowercase();
        let matched = match field.as_str() {
            "sender" => sender_lc.contains(&needle),
            "recipient" => recipient_lc.contains(&needle),
            "subject" => subject_lc.contains(&needle),
            _ => false,
        };
        if !matched {
            continue;
        }
        let action = row.text("action")?;
        let action_val = row.opt_text("action_value")?;
        match action.as_str() {
            "reject" => {
                decision.rejected = true;
                return Ok(decision);
            }
            "move_folder" => {
                if let Some(slug) = action_val.filter(|s| !s.trim().is_empty()) {
                    decision.folder_slug = slug;
                }
            }
            "star" => decision.is_starred = true,
            "mark_read" => decision.is_read = true,
            _ => {}
        }
    }

    Ok(decision)
}

fn header_ids_as_string(val: &HeaderValue<'_>) -> Option<String> {
    match val {
        HeaderValue::Text(s) => Some(format!("<{}>", s.trim().trim_matches(['<', '>']))),
        HeaderValue::TextList(list) => {
            let joined = list
                .iter()
                .map(|s| format!("<{}>", s.trim().trim_matches(['<', '>'])))
                .collect::<Vec<_>>()
                .join(" ");
            if joined.is_empty() {
                None
            } else {
                Some(joined)
            }
        }
        _ => None,
    }
}

fn make_snippet(text: &str) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() <= 160 {
        compact
    } else {
        let mut end = 160;
        while !compact.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &compact[..end])
    }
}

/// Processes a single [`InboundJob`] idempotently: fetches `.eml`, parses MIME, applies routing
/// rules, stores attachments, and persists the message.
pub async fn process_inbound_job(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
) -> Result<QueueOutcome> {
    // 1. Idempotency check
    if let Some(existing) = db
        .query_one(
            "SELECT status FROM inbound_events WHERE idempotency_key = ?",
            &[SqlValue::from(job.idempotency_key.as_str())],
        )
        .await?
        && existing.text("status")? == "processed"
    {
        return Ok(QueueOutcome::Ack);
    }

    // 2. Fetch raw .eml (missing object treated as transient retry)
    let Some(raw_obj) = store.get(&job.raw_storage_key).await? else {
        return Ok(QueueOutcome::Retry {
            delay_secs: 5,
            reason: format!(
                "raw email object `{}` not yet available",
                job.raw_storage_key
            ),
        });
    };

    // 3. Parse RFC 5322 / MIME with mail-parser
    let Some(parsed) = MessageParser::default().parse(raw_obj.bytes.as_ref()) else {
        record_event(db, job, "dead_letter", Some("malformed rfc5322 payload")).await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: "malformed rfc5322 payload".to_owned(),
        });
    };

    // 4. Resolve destination mailbox by envelope_to
    let Some(mb_row) = db
        .query_one(
            "SELECT id, domain_id FROM mailboxes WHERE lower(address) = ?",
            &[SqlValue::from(job.envelope_to.to_ascii_lowercase())],
        )
        .await?
    else {
        record_event(db, job, "dead_letter", Some("unknown recipient mailbox")).await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: format!("unknown recipient mailbox `{}`", job.envelope_to),
        });
    };
    let mailbox_id = mb_row.text("id")?;
    let domain_id = mb_row.text("domain_id")?;

    let (sender_name, sender_address) = parsed
        .from()
        .and_then(|a| a.first())
        .map(|addr| {
            let email = addr
                .address()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| job.envelope_from.clone());
            let name = addr
                .name()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| email.clone());
            (name, email)
        })
        .unwrap_or_else(|| (job.envelope_from.clone(), job.envelope_from.clone()));

    let subject = parsed.subject().unwrap_or("(no subject)").to_owned();
    let rfc_message_id = parsed
        .message_id()
        .map(|id| format!("<{}>", id.trim().trim_matches(['<', '>'])));
    let in_reply_to = header_ids_as_string(parsed.in_reply_to());
    let references = header_ids_as_string(parsed.references());

    // 5. Evaluate routing rules
    let mut decision = evaluate_routing_rules(
        db,
        &domain_id,
        &mailbox_id,
        &sender_address,
        &job.envelope_to,
        &subject,
    )
    .await?;

    let raw_bytes = raw_obj.bytes.as_ref();
    let spam_flag = raw_header_value(raw_bytes, "X-Spam-Flag")
        .is_some_and(|value| value.eq_ignore_ascii_case("yes"));
    let spam_status = raw_header_value(raw_bytes, "X-Spam-Status")
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("yes"));
    let auth_results =
        authentication_results(raw_header_value(raw_bytes, "Authentication-Results").as_deref());
    let dmarc_failed = auth_results["dmarc"] == "fail";
    if spam_flag || spam_status || dmarc_failed {
        decision.folder_slug = "spam".to_owned();
    }
    let spam_score = raw_header_value(raw_bytes, "X-Spam-Score").and_then(|value| {
        let value = value.trim();
        value
            .split_once('.')
            .map_or(value, |(whole, _)| whole)
            .parse::<i64>()
            .ok()
    });
    let auth_results = serde_json::to_string(&auth_results).map_err(|error| {
        GolError::Internal(format!("serialize authentication results failed: {error}"))
    })?;

    if decision.rejected {
        record_event(db, job, "processed", Some("rejected by routing rule")).await?;
        return Ok(QueueOutcome::Ack);
    }

    // Resolve target folder (fallback to inbox if rule referenced an unknown folder)
    let folder_id = match db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = ? AND slug = ?",
            &[
                SqlValue::from(mailbox_id.as_str()),
                SqlValue::from(decision.folder_slug.as_str()),
            ],
        )
        .await?
    {
        Some(r) => r.text("id")?,
        None => {
            let Some(inbox) = db
                .query_one(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND slug = 'inbox'",
                    &[SqlValue::from(mailbox_id.as_str())],
                )
                .await?
            else {
                return Ok(QueueOutcome::DeadLetter {
                    reason: format!("inbox folder missing for mailbox `{mailbox_id}`"),
                });
            };
            inbox.text("id")?
        }
    };

    let body_text = parsed
        .body_text(0)
        .map(|c| c.into_owned())
        .unwrap_or_default();
    let body_html = parsed.body_html(0).map(|c| c.into_owned());
    let snippet_src = if !body_text.trim().is_empty() {
        body_text.as_str()
    } else {
        subject.as_str()
    };
    let snippet = make_snippet(snippet_src);

    let thread_id = resolve_thread_id(
        db,
        &mailbox_id,
        in_reply_to.as_deref(),
        references.as_deref(),
    )
    .await?;

    let msg_id = generate_opaque_token("msg")?;

    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, cc_addresses, bcc_addresses, in_reply_to, references_header,
             raw_storage_key, subject, snippet, body_text, body_html, is_read, is_starred,
             snoozed_until, trashed_at, spam_score, auth_results, received_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, '', '', ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?)",
        &[
            SqlValue::from(msg_id.as_str()),
            SqlValue::from(mailbox_id.as_str()),
            SqlValue::from(folder_id.as_str()),
            SqlValue::from(thread_id.as_str()),
            SqlValue::from(rfc_message_id),
            SqlValue::from(sender_name.as_str()),
            SqlValue::from(sender_address.as_str()),
            SqlValue::from(job.envelope_to.as_str()),
            SqlValue::from(in_reply_to),
            SqlValue::from(references),
            SqlValue::from(job.raw_storage_key.as_str()),
            SqlValue::from(subject.as_str()),
            SqlValue::from(snippet.as_str()),
            SqlValue::from(body_text.as_str()),
            SqlValue::from(body_html),
            SqlValue::from(decision.is_read),
            SqlValue::from(decision.is_starred),
            SqlValue::from(spam_score),
            SqlValue::from(auth_results.as_str()),
            SqlValue::from(job.received_at),
        ],
    )
    .await?;

    // 6. Store extracted MIME attachments
    for (idx, att) in parsed.attachments().enumerate() {
        let att_id = generate_opaque_token("att")?;
        let filename = att
            .attachment_name()
            .filter(|n| !n.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("attachment-{idx}.bin"));
        let content_type = att
            .content_type()
            .map(|ct| match ct.subtype() {
                Some(sub) => format!("{}/{sub}", ct.ctype()),
                None => ct.ctype().to_owned(),
            })
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let contents = att.contents();
        let att_key = format!("attachments/{mailbox_id}/{msg_id}/{att_id}");

        store
            .put(
                &att_key,
                Bytes::copy_from_slice(contents),
                Some(&content_type),
            )
            .await?;

        db.execute(
            "INSERT INTO attachments
                (id, message_id, mailbox_id, filename, content_type, size_bytes, storage_key, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(att_id.as_str()),
                SqlValue::from(msg_id.as_str()),
                SqlValue::from(mailbox_id.as_str()),
                SqlValue::from(filename.as_str()),
                SqlValue::from(content_type.as_str()),
                SqlValue::from(contents.len() as i64),
                SqlValue::from(att_key.as_str()),
                SqlValue::from(job.received_at),
            ],
        )
        .await?;
    }

    record_event(db, job, "processed", None).await?;
    Ok(QueueOutcome::Ack)
}

async fn record_event(
    db: &dyn Database,
    job: &InboundJob,
    status: &str,
    last_error: Option<&str>,
) -> Result<()> {
    db.execute(
        "INSERT INTO inbound_events (idempotency_key, raw_storage_key, status, attempts, last_error, created_at)
         VALUES (?, ?, ?, 1, ?, ?)
         ON CONFLICT(idempotency_key) DO UPDATE SET
            status = excluded.status,
            attempts = inbound_events.attempts + 1,
            last_error = excluded.last_error",
        &[
            SqlValue::from(job.idempotency_key.as_str()),
            SqlValue::from(job.raw_storage_key.as_str()),
            SqlValue::from(status),
            SqlValue::from(last_error),
            SqlValue::from(job.received_at),
        ],
    )
    .await?;
    Ok(())
}

/// [`QueueConsumer`] implementation that decodes and runs [`InboundJob`] payloads.
pub struct InboundConsumer {
    db: Arc<dyn Database>,
    store: Arc<dyn ObjectStore>,
}

impl InboundConsumer {
    /// Creates a new [`InboundConsumer`].
    #[must_use]
    pub fn new(db: Arc<dyn Database>, store: Arc<dyn ObjectStore>) -> Self {
        Self { db, store }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl QueueConsumer for InboundConsumer {
    async fn process(&self, msg: &QueueMessage) -> Result<QueueOutcome> {
        let job: InboundJob = match serde_json::from_slice(&msg.payload) {
            Ok(j) => j,
            Err(err) => {
                return Ok(QueueOutcome::DeadLetter {
                    reason: format!("invalid inbound job json: {err}"),
                });
            }
        };
        process_inbound_job(self.db.as_ref(), self.store.as_ref(), &job).await
    }
}
