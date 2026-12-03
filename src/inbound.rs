//! Inbound MIME ingestion (`mail-parser`), routing rules, idempotent queue consumer, and retries.

use std::sync::Arc;

use bytes::Bytes;
use mail_parser::{HeaderValue, MessageParser, MimeHeaders};
use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::{generate_opaque_token, hash_token_sha256};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::HttpClient;
use wasi_forge::mail::{MailTransport, OutboundEmail};
use wasi_forge::queue::{QueueConsumer, QueueMessage, QueueOutcome, QueueProducer};
use wasi_forge::storage::ObjectStore;

use crate::general::load_general;
use crate::outbound::{SendInput, build_outbound_mime};
use crate::providers::MailTransportResolver;
use crate::spam::{
    SpamInput, load_settings as load_spam_settings, score_message, sender_lists, sender_reputation,
    training_counts,
};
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
        return Err(ForgeError::PayloadTooLarge {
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
        .map_err(|e| ForgeError::Internal(format!("serialize inbound job failed: {e}")))?;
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
             WHERE enabled = TRUE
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
    process_inbound_job_with_transport(db, store, job, None).await
}

/// Processes an inbound job and dispatches an eligible mailbox auto-reply when a transport is supplied.
pub async fn process_inbound_job_with_transport(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
    mail_transport: Option<&dyn MailTransport>,
) -> Result<QueueOutcome> {
    let secret_key = crate::secret_box::key_from_secret(None);
    process_inbound_job_with_transport_and_secret(db, store, job, mail_transport, &secret_key).await
}

/// Processes an inbound job with the configured secret key for webhook delivery.
pub async fn process_inbound_job_with_transport_and_secret(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
    mail_transport: Option<&dyn MailTransport>,
    secret_key: &[u8; 32],
) -> Result<QueueOutcome> {
    if let Some(transport) = mail_transport {
        let resolver = FixedMailTransportResolver(transport);
        process_inbound_job_with_resolver_and_secret(db, store, job, Some(&resolver), secret_key)
            .await
    } else {
        process_inbound_job_with_resolver_and_secret(db, store, job, None, secret_key).await
    }
}

/// Processes an inbound job and routes automatic replies by sender domain.
pub async fn process_inbound_job_with_resolver_and_secret(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
    resolver: Option<&dyn MailTransportResolver>,
    secret_key: &[u8; 32],
) -> Result<QueueOutcome> {
    process_inbound_job_with_resolver_and_secret_and_http(
        db, store, job, resolver, secret_key, None,
    )
    .await
}

/// Processes an inbound job and optionally delivers new-message push notifications.
pub async fn process_inbound_job_with_resolver_and_secret_and_http(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
    resolver: Option<&dyn MailTransportResolver>,
    secret_key: &[u8; 32],
    push_http: Option<&dyn HttpClient>,
) -> Result<QueueOutcome> {
    process_inbound_job_with_resolver_and_secret_and_push(
        db, store, job, resolver, secret_key, push_http, None,
    )
    .await
}

/// Processes an inbound job with the shared post-delivery Web Push hook.
pub async fn process_inbound_job_with_resolver_and_secret_and_push(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job: &InboundJob,
    resolver: Option<&dyn MailTransportResolver>,
    secret_key: &[u8; 32],
    push_http: Option<&dyn HttpClient>,
    push_subject: Option<&str>,
) -> Result<QueueOutcome> {
    // 1. Idempotency check
    if let Some(existing) = db
        .query_one(
            "SELECT status FROM inbound_events WHERE idempotency_key = ?",
            &[SqlValue::from(job.idempotency_key.as_str())],
        )
        .await?
        && matches!(
            existing.text("status")?.as_str(),
            "processed" | "rejected" | "forward_intent"
        )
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
    let settings = load_general(db).await?;
    if raw_obj.bytes.len() > settings.max_message_bytes() {
        record_event(
            db,
            job,
            "dead_letter",
            Some("workspace message size limit exceeded"),
        )
        .await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: "workspace message size limit exceeded".to_owned(),
        });
    }

    // 3. Parse RFC 5322 / MIME with mail-parser
    let Some(parsed) = MessageParser::default().parse(raw_obj.bytes.as_ref()) else {
        record_event(db, job, "dead_letter", Some("malformed rfc5322 payload")).await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: "malformed rfc5322 payload".to_owned(),
        });
    };

    let (sender_name, sender_address) = parsed
        .from()
        .and_then(|addresses| addresses.first())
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

    // 4. Apply domain reject rules, exact mailbox/alias delivery, then catch-all fallback.
    let routing = crate::routing::evaluate(db, &sender_address, &job.envelope_to).await?;
    match routing.decision.as_str() {
        "reject" => {
            let detail = routing.matched_rule.as_deref().unwrap_or("reject rule");
            record_event(db, job, "rejected", Some(detail)).await?;
            return Ok(QueueOutcome::Ack);
        }
        "forward" => {
            let intent = format!(
                "rule={};to={}",
                routing.matched_rule.as_deref().unwrap_or("unknown"),
                routing.forward_to.as_deref().unwrap_or("")
            );
            record_event(db, job, "forward_intent", Some(&intent)).await?;
            return Ok(QueueOutcome::Ack);
        }
        "deliver" => {}
        _ => {
            record_event(db, job, "dead_letter", Some("unknown recipient mailbox")).await?;
            return Ok(QueueOutcome::DeadLetter {
                reason: format!("unknown recipient mailbox `{}`", job.envelope_to),
            });
        }
    }
    let Some(routed_mailbox_id) = routing.mailbox_id.as_deref() else {
        record_event(
            db,
            job,
            "dead_letter",
            Some("routing decision has no destination"),
        )
        .await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: "routing decision has no destination".to_owned(),
        });
    };
    let Some(mb_row) = db
        .query_one(
            "SELECT id, domain_id FROM mailboxes WHERE id = ?",
            &[SqlValue::from(routed_mailbox_id)],
        )
        .await?
    else {
        record_event(
            db,
            job,
            "dead_letter",
            Some("routed mailbox no longer exists"),
        )
        .await?;
        return Ok(QueueOutcome::DeadLetter {
            reason: "routed mailbox no longer exists".to_owned(),
        });
    };
    let mailbox_id = mb_row.text("id")?;
    let domain_id = mb_row.text("domain_id")?;
    let blocked_sender = db
        .query_one(
            "SELECT c.id FROM contacts c
             JOIN mailbox_members mm ON mm.user_id = c.user_id
             WHERE mm.mailbox_id = ? AND c.is_blocked = 1 AND LOWER(c.email) = LOWER(?)
             LIMIT 1",
            &[
                SqlValue::from(mailbox_id.as_str()),
                SqlValue::from(sender_address.as_str()),
            ],
        )
        .await?
        .is_some();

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
    let mut auth_results =
        authentication_results(raw_header_value(raw_bytes, "Authentication-Results").as_deref());
    let body_text = parsed
        .body_text(0)
        .map(|content| content.into_owned())
        .unwrap_or_default();
    let body_html = parsed.body_html(0).map(|content| content.into_owned());
    let (allowlist, blocklist) = sender_lists(db).await?;
    let allowlisted = allowlist
        .iter()
        .any(|pattern| sender_matches(pattern, &sender_address));
    let blocklisted = blocklist
        .iter()
        .any(|pattern| sender_matches(pattern, &sender_address));
    let spam_settings = load_spam_settings(db).await?;
    let training = training_counts(db).await?;
    let (sender_spam_count, sender_ham_count) = sender_reputation(db, &sender_address).await?;
    let spam = score_message(
        &SpamInput {
            sender: &sender_address,
            reply_to: raw_header_value(raw_bytes, "Reply-To").as_deref(),
            subject: &subject,
            body: &body_text,
            html_only: body_text.trim().is_empty() && body_html.is_some(),
            has_date: raw_header_value(raw_bytes, "Date").is_some(),
            has_message_id: raw_header_value(raw_bytes, "Message-ID").is_some(),
            auth_results: &auth_results,
            allowlisted,
            blocklisted,
            sender_spam_count,
            sender_ham_count,
        },
        &spam_settings,
        &training,
    );
    let dmarc_failed = auth_results["dmarc"] == "fail";
    if !allowlisted
        && spam_settings
            .reject_threshold
            .is_some_and(|threshold| spam.score >= threshold)
    {
        decision.rejected = true;
    }
    if spam.is_spam || (!allowlisted && (spam_flag || spam_status || dmarc_failed)) {
        decision.folder_slug = "spam".to_owned();
    }
    let external_spam_score = raw_header_value(raw_bytes, "X-Spam-Score").and_then(|value| {
        let value = value.trim();
        value
            .split_once('.')
            .map_or(value, |(whole, _)| whole)
            .parse::<i64>()
            .ok()
    });
    let spam_score = external_spam_score.unwrap_or_else(|| spam.score.round() as i64);
    if let Some(results) = auth_results.as_object_mut() {
        results.insert(
            "spam".to_owned(),
            serde_json::json!({
                "score": spam.score,
                "threshold": spam_settings.threshold,
                "is_spam": spam.is_spam,
                "signals": spam.signals,
            }),
        );
    }
    let auth_results = serde_json::to_string(&auth_results).map_err(|error| {
        ForgeError::Internal(format!("serialize authentication results failed: {error}"))
    })?;

    if decision.rejected {
        record_event(db, job, "processed", Some("rejected by routing rule")).await?;
        return Ok(QueueOutcome::Ack);
    }

    // Resolve target folder (fallback to inbox if rule referenced an unknown folder)
    let mut folder_id = match db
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

    let rule_effects = crate::rules::apply_rules(
        db,
        &mailbox_id,
        &crate::rules::MessageFacts {
            from: sender_address.clone(),
            to: job.envelope_to.clone(),
            cc: raw_header_value(raw_bytes, "Cc").unwrap_or_default(),
            subject: subject.clone(),
            body: body_text.clone(),
            has_attachment: parsed.attachments().next().is_some(),
            size_bytes: raw_bytes.len() as u64,
        },
        &folder_id,
        decision.is_read,
        decision.is_starred,
    )
    .await?;
    folder_id = rule_effects.folder_id;
    decision.is_read = rule_effects.is_read;
    decision.is_starred = rule_effects.is_starred;
    if blocked_sender
        && let Some(spam_folder) = db
            .query_one(
                "SELECT id FROM folders WHERE mailbox_id = ? AND slug = 'spam'",
                &[SqlValue::from(mailbox_id.as_str())],
            )
            .await?
    {
        folder_id = spam_folder.text("id")?;
    }
    if let Some(folder) = db
        .query_one(
            "SELECT slug FROM folders WHERE id = ? AND mailbox_id = ?",
            &[
                SqlValue::from(folder_id.as_str()),
                SqlValue::from(mailbox_id.as_str()),
            ],
        )
        .await?
    {
        decision.folder_slug = folder.text("slug")?;
    }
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
    db.execute(
        "UPDATE follow_ups SET status = 'replied'
         WHERE mailbox_id = ? AND thread_id = ? AND status IN ('pending', 'triggered')",
        &[
            SqlValue::from(mailbox_id.as_str()),
            SqlValue::from(thread_id.as_str()),
        ],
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
    for member in db
        .query(
            "SELECT user_id FROM mailbox_members WHERE mailbox_id = ?",
            &[SqlValue::from(mailbox_id.as_str())],
        )
        .await?
    {
        crate::pim::upsert_contact_from_message(
            db,
            &member.text("user_id")?,
            &sender_name,
            &sender_address,
            job.received_at,
        )
        .await?;
    }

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
        let content_type = if settings.blocks_filename(&filename) {
            "application/x-mailer-blocked".to_owned()
        } else {
            content_type
        };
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

    if let Some(resolver) = resolver
        && let Err(error) = send_auto_reply(
            db,
            resolver,
            &mailbox_id,
            &sender_address,
            &decision.folder_slug,
            raw_bytes,
            job.received_at,
        )
        .await
    {
        tracing::warn!(mailbox_id, error = %error, "inbound auto-reply failed");
    }
    record_event(db, job, "processed", None).await?;
    let push_payload = serde_json::json!({
        "id": msg_id,
        "mailbox_id": mailbox_id,
        "thread_id": thread_id,
        "subject": subject,
        "sender": sender_name,
    });
    if let Ok(http) = crate::webhooks::runtime_http_client() {
        let _ = crate::webhooks::dispatch_event(
            db,
            http.as_ref(),
            secret_key,
            "message.received",
            &push_payload,
            job.received_at,
        )
        .await;
    }
    let notification_payload = serde_json::to_string(&push_payload).map_err(|error| {
        ForgeError::Internal(format!("serialize realtime event failed: {error}"))
    })?;
    let notification_id = job.idempotency_key.as_str();
    let insert_event = match db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => {
            "INSERT IGNORE INTO realtime_events (id, mailbox_id, event_type, payload_json, timestamp) VALUES (?, ?, 'message.received', ?, ?)"
        }
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "INSERT INTO realtime_events (id, mailbox_id, event_type, payload_json, timestamp)
             VALUES (?, ?, 'message.received', ?, ?) ON CONFLICT(id) DO NOTHING"
        }
    };
    if let Err(error) = db
        .execute(
            insert_event,
            &[
                SqlValue::from(notification_id),
                SqlValue::from(mailbox_id.as_str()),
                SqlValue::from(notification_payload.as_str()),
                SqlValue::from(job.received_at),
            ],
        )
        .await
    {
        tracing::warn!(mailbox_id, error = %error, "could not persist inbound notification");
    }
    if let Some(http) = push_http {
        let payload = serde_json::json!({
            "title": subject,
            "body": format!("New message from {sender_name}"),
            "url": "/inbox",
            "tag": format!("message-{msg_id}"),
        });
        if let Err(error) = dispatch_new_message_push(
            db,
            http,
            secret_key,
            push_subject,
            &mailbox_id,
            &payload,
            job.received_at,
        )
        .await
        {
            tracing::warn!(mailbox_id, %error, "new-message push dispatch failed");
        }
    }
    Ok(QueueOutcome::Ack)
}

async fn dispatch_new_message_push(
    db: &dyn Database,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    push_subject: Option<&str>,
    mailbox_id: &str,
    payload: &serde_json::Value,
    now: i64,
) -> Result<()> {
    let users = db
        .query(
            "SELECT user_id FROM mailbox_members WHERE mailbox_id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?;
    for row in users {
        let user_id = row.text("user_id")?;
        if let Err(error) = crate::push::send_to_user_with_subject(
            db,
            http,
            secret_key,
            &user_id,
            payload,
            now,
            push_subject,
        )
        .await
        {
            tracing::warn!(%error, user_id, "new-message push failed");
        }
    }
    Ok(())
}

fn sender_matches(pattern: &str, address: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    let address = address.trim().to_ascii_lowercase();
    if pattern == address {
        return true;
    }
    if let Some(domain) = pattern.strip_prefix("*@") {
        return address
            .split_once('@')
            .is_some_and(|(_, actual)| actual == domain);
    }
    if let Some(domain) = pattern.strip_prefix('@') {
        return address
            .split_once('@')
            .is_some_and(|(_, actual)| actual == domain);
    }
    false
}

async fn send_auto_reply(
    db: &dyn Database,
    resolver: &dyn MailTransportResolver,
    mailbox_id: &str,
    sender_address: &str,
    folder_slug: &str,
    raw_message: &[u8],
    now: i64,
) -> Result<()> {
    let auto_submitted = raw_header_value(raw_message, "Auto-Submitted")
        .is_some_and(|value| !value.trim().eq_ignore_ascii_case("no"));
    let precedence = raw_header_value(raw_message, "Precedence").unwrap_or_default();
    let sender_local = sender_address
        .split_once('@')
        .map(|(local, _)| local.to_ascii_lowercase())
        .unwrap_or_default();
    let automated_sender = ["noreply", "no-reply", "mailer-daemon", "postmaster"]
        .iter()
        .any(|marker| sender_local.contains(marker));
    let list_message = raw_header_value(raw_message, "List-Id").is_some()
        || raw_header_value(raw_message, "List-Unsubscribe").is_some()
        || raw_header_value(raw_message, "X-Auto-Response-Suppress").is_some()
        || ["bulk", "list", "junk"]
            .iter()
            .any(|kind| precedence.to_ascii_lowercase().contains(kind));
    if folder_slug == "spam"
        || auto_submitted
        || list_message
        || automated_sender
        || sender_address.trim().is_empty()
        || !wasi_forge::validation::is_valid_email(sender_address)
    {
        return Ok(());
    }
    let Some(config) = db
        .query_one(
            "SELECT enabled, subject, body_text, starts_at, ends_at, once_per_days
             FROM auto_replies WHERE mailbox_id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
    else {
        return Ok(());
    };
    if !config.bool("enabled")?
        || config
            .opt_i64("starts_at")?
            .is_some_and(|starts| now < starts)
        || config.opt_i64("ends_at")?.is_some_and(|ends| now > ends)
    {
        return Ok(());
    }
    let Some(mailbox) = db
        .query_one(
            "SELECT address, display_name FROM mailboxes WHERE id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
    else {
        return Ok(());
    };
    let mailbox_address = mailbox.text("address")?;
    if mailbox_address.eq_ignore_ascii_case(sender_address) {
        return Ok(());
    }
    let once_per_days = config.i64("once_per_days")?.clamp(1, 30);
    let cutoff = now.saturating_sub(once_per_days.saturating_mul(86_400));
    let sender = sender_address.trim().to_ascii_lowercase();
    let sender_hash = hash_token_sha256(&sender);
    let id = generate_opaque_token("ard")?;
    let insert_sql = match db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => {
            "INSERT INTO auto_reply_deliveries
             (id, mailbox_id, recipient_hash, window_start, sent_at, sender_address, last_sent_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE
               id = IF(last_sent_at <= ?, VALUES(id), id),
               recipient_hash = IF(last_sent_at <= ?, VALUES(recipient_hash), recipient_hash),
               window_start = IF(last_sent_at <= ?, VALUES(window_start), window_start),
               sent_at = IF(last_sent_at <= ?, VALUES(sent_at), sent_at),
               last_sent_at = IF(last_sent_at <= ?, VALUES(last_sent_at), last_sent_at)"
        }
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "INSERT INTO auto_reply_deliveries
             (id, mailbox_id, recipient_hash, window_start, sent_at, sender_address, last_sent_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(mailbox_id, sender_address) DO UPDATE SET
               id = excluded.id, recipient_hash = excluded.recipient_hash,
               window_start = excluded.window_start, sent_at = excluded.sent_at,
               last_sent_at = excluded.last_sent_at
             WHERE auto_reply_deliveries.last_sent_at <= ?"
        }
    };
    let mut params = vec![
        SqlValue::from(id.as_str()),
        SqlValue::from(mailbox_id),
        SqlValue::from(sender_hash.as_str()),
        SqlValue::from(now),
        SqlValue::from(now),
        SqlValue::from(sender.as_str()),
        SqlValue::from(now),
    ];
    let threshold_params = if db.dialect() == wasi_forge::db::SqlDialect::Mysql {
        5
    } else {
        1
    };
    params.extend(std::iter::repeat_n(
        SqlValue::from(cutoff),
        threshold_params,
    ));
    if db.execute(insert_sql, &params).await? == 0 {
        return Ok(());
    }

    let message_id = generate_opaque_token("auto")?;
    let identity_domain = mailbox_address
        .split_once('@')
        .map_or("localhost", |(_, domain)| domain);
    let input = SendInput {
        mailbox_id: mailbox_id.to_owned(),
        to: vec![sender.clone()],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: {
            let configured = config.text("subject")?;
            if configured.trim().is_empty() {
                "Automatic reply".to_owned()
            } else {
                configured
            }
        },
        body_text: config.text("body_text")?,
        body_html: None,
        attachments: Vec::new(),
        in_reply_to: None,
        references: None,
        draft_id: None,
        track_opens: None,
        follow_up_days: None,
        tracking_base_url: None,
    };
    let mime = build_outbound_mime(
        &mailbox.text("display_name")?,
        &mailbox_address,
        &input,
        &format!("<{message_id}@{identity_domain}>"),
        None,
    )?;
    let mut raw_mime = Vec::with_capacity(mime.len() + 64);
    raw_mime
        .extend_from_slice(b"Auto-Submitted: auto-replied\r\nX-Auto-Response-Suppress: All\r\n");
    raw_mime.extend_from_slice(mime.as_ref());
    let sender_domain = mailbox_address
        .split_once('@')
        .map_or_else(|| "localhost".to_owned(), |(_, domain)| domain.to_owned());
    let email = OutboundEmail {
        envelope_from: mailbox_address,
        envelope_to: vec![sender],
        message_id: message_id.clone(),
        raw_mime: Bytes::from(raw_mime),
    };
    if let Err(error) = resolver.send_for_domain(&sender_domain, email).await {
        let _ = db
            .execute(
                "DELETE FROM auto_reply_deliveries WHERE mailbox_id = ? AND sender_address = ? AND last_sent_at = ?",
                &[
                    SqlValue::from(mailbox_id),
                    SqlValue::from(sender_address.trim().to_ascii_lowercase()),
                    SqlValue::from(now),
                ],
            )
            .await;
        return Err(error);
    }
    Ok(())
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
    mail_transport: Option<Arc<dyn MailTransport>>,
    resolver: Option<Arc<dyn MailTransportResolver>>,
    push_http: Option<Arc<dyn HttpClient>>,
    secret_key: [u8; 32],
    push_subject: Option<String>,
}

struct FixedMailTransportResolver<'a>(&'a dyn MailTransport);

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransportResolver for FixedMailTransportResolver<'_> {
    async fn send_for_domain(
        &self,
        _sender_domain: &str,
        email: OutboundEmail,
    ) -> Result<wasi_forge::mail::SendReceipt> {
        self.0.send(email).await
    }
}

impl InboundConsumer {
    /// Creates a new [`InboundConsumer`].
    #[must_use]
    pub fn new(db: Arc<dyn Database>, store: Arc<dyn ObjectStore>) -> Self {
        Self {
            db,
            store,
            mail_transport: None,
            resolver: None,
            push_http: None,
            secret_key: crate::secret_box::key_from_secret(None),
            push_subject: None,
        }
    }

    /// Creates a consumer that dispatches eligible automatic replies through `mail_transport`.
    #[must_use]
    pub fn with_transport(
        db: Arc<dyn Database>,
        store: Arc<dyn ObjectStore>,
        mail_transport: Arc<dyn MailTransport>,
    ) -> Self {
        Self {
            db,
            store,
            mail_transport: Some(mail_transport),
            resolver: None,
            push_http: None,
            secret_key: crate::secret_box::key_from_secret(None),
            push_subject: None,
        }
    }

    /// Creates a native consumer sharing the Workers post-delivery push hook.
    #[must_use]
    pub fn with_push(
        db: Arc<dyn Database>,
        store: Arc<dyn ObjectStore>,
        resolver: Arc<dyn MailTransportResolver>,
        push_http: Arc<dyn HttpClient>,
        secret_key: [u8; 32],
        push_subject: Option<String>,
    ) -> Self {
        Self {
            db,
            store,
            mail_transport: None,
            resolver: Some(resolver),
            push_http: Some(push_http),
            secret_key,
            push_subject,
        }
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
        let resolver = self.resolver.as_deref();
        if let Some(resolver) = resolver {
            return process_inbound_job_with_resolver_and_secret_and_push(
                self.db.as_ref(),
                self.store.as_ref(),
                &job,
                Some(resolver),
                &self.secret_key,
                self.push_http.as_deref(),
                self.push_subject.as_deref(),
            )
            .await;
        }
        if let Some(transport) = self.mail_transport.as_deref() {
            let resolver = FixedMailTransportResolver(transport);
            return process_inbound_job_with_resolver_and_secret_and_push(
                self.db.as_ref(),
                self.store.as_ref(),
                &job,
                Some(&resolver),
                &self.secret_key,
                self.push_http.as_deref(),
                self.push_subject.as_deref(),
            )
            .await;
        }
        process_inbound_job_with_resolver_and_secret_and_push(
            self.db.as_ref(),
            self.store.as_ref(),
            &job,
            None,
            &self.secret_key,
            self.push_http.as_deref(),
            self.push_subject.as_deref(),
        )
        .await
    }
}
