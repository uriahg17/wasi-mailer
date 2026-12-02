//! Outbound drafts, `mail-builder` MIME assembly, send permissions, and persistence.

use bytes::Bytes;
use gol::auth::password::generate_opaque_token;
use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result, ValidationErrors};
use gol::mail::OutboundEmail;
use gol::storage::ObjectStore;
use gol::validation::{Validate, finish_validation, is_valid_email};
use mail_builder::MessageBuilder;
use serde::{Deserialize, Serialize};

use crate::access::MailboxScope;
use crate::general::load_general;
use crate::providers::MailTransportResolver;
use crate::threading::{build_references, generate_rfc_message_id, resolve_thread_id};

/// Request payload for saving or updating a draft.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DraftInput {
    /// Mailbox ID to save the draft under (must be in caller's send-capable scope).
    pub mailbox_id: String,
    /// Comma-separated `To` addresses (may be empty while drafting).
    #[serde(default)]
    pub to: Vec<String>,
    /// Optional `Cc` addresses.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Optional `Bcc` addresses.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Draft subject.
    #[serde(default)]
    pub subject: String,
    /// Plain-text body.
    #[serde(default)]
    pub body_text: String,
    /// Optional HTML body.
    #[serde(default)]
    pub body_html: Option<String>,
    /// Optional `In-Reply-To` Message-ID.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// Optional `References` header.
    #[serde(default)]
    pub references: Option<String>,
}

/// Request payload for sending an outbound message.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SendInput {
    /// Mailbox ID to send from (requires at least `send_on_behalf` permission).
    pub mailbox_id: String,
    /// Non-empty list of `To` recipient email addresses.
    pub to: Vec<String>,
    /// Optional `Cc` recipient email addresses.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Optional `Bcc` recipient email addresses (never emitted in RFC 5322 headers).
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub body_text: String,
    /// Optional HTML body.
    #[serde(default)]
    pub body_html: Option<String>,
    /// Optional `In-Reply-To` Message-ID for threading replies.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// Optional `References` header for threading replies.
    #[serde(default)]
    pub references: Option<String>,
    /// Optional existing draft ID to remove once sent.
    #[serde(default)]
    pub draft_id: Option<String>,
}

impl Validate for SendInput {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if self.mailbox_id.trim().is_empty() {
            errors.add("mailbox_id", "mailbox_id is required");
        }
        if self.to.is_empty() {
            errors.add("to", "at least one recipient is required");
        }
        for addr in &self.to {
            if !is_valid_email(addr) {
                errors.add("to", format!("invalid email address `{addr}`"));
            }
        }
        for addr in &self.cc {
            if !is_valid_email(addr) {
                errors.add("cc", format!("invalid email address `{addr}`"));
            }
        }
        for addr in &self.bcc {
            if !is_valid_email(addr) {
                errors.add("bcc", format!("invalid email address `{addr}`"));
            }
        }
        if self.subject.trim().is_empty() {
            errors.add("subject", "subject is required");
        }
        finish_validation(errors)
    }
}

/// Response returned after saving a draft.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftResult {
    /// Draft message ID.
    pub id: String,
    /// Owning mailbox ID.
    pub mailbox_id: String,
    /// Thread ID.
    pub thread_id: String,
}

/// Response returned after sending a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendResult {
    /// Persisted sent message ID.
    pub id: String,
    /// Computed thread ID.
    pub thread_id: String,
    /// Generated RFC 5322 `Message-ID`.
    pub rfc_message_id: String,
    /// Provider receipt ID.
    pub provider_message_id: String,
    /// Object storage key of the archived raw `.eml`.
    pub raw_storage_key: String,
}

struct MailboxIdentity {
    address: String,
    display_name: String,
    domain: String,
}

async fn load_mailbox_identity(db: &dyn Database, mailbox_id: &str) -> Result<MailboxIdentity> {
    let Some(row) = db
        .query_one(
            "SELECT address, display_name FROM mailboxes WHERE id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
    else {
        return Err(GolError::NotFound("mailbox not found".to_owned()));
    };
    let address = row.text("address")?;
    let display_name = row.text("display_name")?;
    let domain = address
        .split_once('@')
        .map(|(_, d)| d.to_owned())
        .unwrap_or_else(|| "localhost".to_owned());
    Ok(MailboxIdentity {
        address,
        display_name,
        domain,
    })
}

async fn find_folder_id(db: &dyn Database, mailbox_id: &str, slug: &str) -> Result<String> {
    let Some(row) = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = ? AND slug = ?",
            &[SqlValue::from(mailbox_id), SqlValue::from(slug)],
        )
        .await?
    else {
        return Err(GolError::Internal(format!(
            "folder `{slug}` missing for mailbox `{mailbox_id}`"
        )));
    };
    row.text("id")
}

fn make_snippet(body_text: &str) -> String {
    let trimmed = body_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.len() <= 160 {
        trimmed
    } else {
        let mut end = 160;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &trimmed[..end])
    }
}

/// Builds an RFC 5322 MIME payload via `mail-builder`.
///
/// Note: `Bcc` addresses are intentionally omitted from RFC 5322 headers and carried only in `envelope_to`.
pub fn build_outbound_mime(
    from_name: &str,
    from_address: &str,
    input: &SendInput,
    rfc_message_id: &str,
    references: Option<&str>,
) -> Result<Bytes> {
    let mut builder = MessageBuilder::new()
        .from((from_name, from_address))
        .subject(input.subject.trim())
        .message_id(rfc_message_id.trim_matches(['<', '>']))
        .text_body(input.body_text.clone());

    let to_addrs: Vec<&str> = input.to.iter().map(|s| s.trim()).collect();
    builder = builder.to(to_addrs);

    if !input.cc.is_empty() {
        let cc_addrs: Vec<&str> = input.cc.iter().map(|s| s.trim()).collect();
        builder = builder.cc(cc_addrs);
    }

    if let Some(ref html) = input.body_html
        && !html.trim().is_empty()
    {
        builder = builder.html_body(html.clone());
    }

    if let Some(ref irt) = input.in_reply_to
        && !irt.trim().is_empty()
    {
        builder = builder.in_reply_to(irt.trim().trim_matches(['<', '>']));
    }

    if let Some(refs) = references {
        let ref_tokens: Vec<&str> = refs
            .split_whitespace()
            .map(|t| t.trim_matches(['<', '>']))
            .filter(|t| !t.is_empty())
            .collect();
        if !ref_tokens.is_empty() {
            builder = builder.references(ref_tokens);
        }
    }

    let raw = builder
        .write_to_vec()
        .map_err(|e| GolError::Internal(format!("mime build failed: {e}")))?;
    Ok(Bytes::from(raw))
}

/// Saves a new draft into the mailbox's `drafts` folder (requires send-capable `scope`).
pub async fn save_draft(
    db: &dyn Database,
    send_scope: &MailboxScope,
    input: &DraftInput,
    now_unix: i64,
) -> Result<DraftResult> {
    if !send_scope.contains(&input.mailbox_id) {
        return Err(GolError::Forbidden(
            "send permission denied for mailbox".to_owned(),
        ));
    }
    let identity = load_mailbox_identity(db, &input.mailbox_id).await?;
    let drafts_folder = find_folder_id(db, &input.mailbox_id, "drafts").await?;
    let draft_id = generate_opaque_token("drf")?;
    let thread_id = resolve_thread_id(
        db,
        &input.mailbox_id,
        input.in_reply_to.as_deref(),
        input.references.as_deref(),
    )
    .await?;

    let to_joined = input.to.join(", ");
    let cc_joined = input.cc.join(", ");
    let bcc_joined = input.bcc.join(", ");
    let snippet = make_snippet(&input.body_text);

    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, cc_addresses, bcc_addresses, in_reply_to, references_header,
             subject, snippet, body_text, body_html, is_read, is_starred, received_at)
         VALUES (?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 0, ?)",
        &[
            SqlValue::from(draft_id.as_str()),
            SqlValue::from(input.mailbox_id.as_str()),
            SqlValue::from(drafts_folder.as_str()),
            SqlValue::from(thread_id.as_str()),
            SqlValue::from(identity.display_name.as_str()),
            SqlValue::from(identity.address.as_str()),
            SqlValue::from(to_joined.as_str()),
            SqlValue::from(cc_joined.as_str()),
            SqlValue::from(bcc_joined.as_str()),
            SqlValue::from(input.in_reply_to.clone()),
            SqlValue::from(input.references.clone()),
            SqlValue::from(input.subject.as_str()),
            SqlValue::from(snippet.as_str()),
            SqlValue::from(input.body_text.as_str()),
            SqlValue::from(input.body_html.clone()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(DraftResult {
        id: draft_id,
        mailbox_id: input.mailbox_id.clone(),
        thread_id,
    })
}

/// Updates an existing draft in place (scoped to `send_scope` and `drafts` folder).
pub async fn update_draft(
    db: &dyn Database,
    send_scope: &MailboxScope,
    draft_id: &str,
    input: &DraftInput,
    now_unix: i64,
) -> Result<DraftResult> {
    if !send_scope.contains(&input.mailbox_id) {
        return Err(GolError::Forbidden(
            "send permission denied for mailbox".to_owned(),
        ));
    }
    let drafts_folder = find_folder_id(db, &input.mailbox_id, "drafts").await?;
    let Some(row) = db
        .query_one(
            "SELECT thread_id FROM messages WHERE id = ? AND mailbox_id = ? AND folder_id = ?",
            &[
                SqlValue::from(draft_id),
                SqlValue::from(input.mailbox_id.as_str()),
                SqlValue::from(drafts_folder.as_str()),
            ],
        )
        .await?
    else {
        return Err(GolError::NotFound("draft not found".to_owned()));
    };
    let thread_id = row.text("thread_id")?;

    let to_joined = input.to.join(", ");
    let cc_joined = input.cc.join(", ");
    let bcc_joined = input.bcc.join(", ");
    let snippet = make_snippet(&input.body_text);

    db.execute(
        "UPDATE messages
         SET recipient_addresses = ?, cc_addresses = ?, bcc_addresses = ?,
             in_reply_to = ?, references_header = ?, subject = ?, snippet = ?,
             body_text = ?, body_html = ?, received_at = ?
         WHERE id = ? AND mailbox_id = ? AND folder_id = ?",
        &[
            SqlValue::from(to_joined.as_str()),
            SqlValue::from(cc_joined.as_str()),
            SqlValue::from(bcc_joined.as_str()),
            SqlValue::from(input.in_reply_to.clone()),
            SqlValue::from(input.references.clone()),
            SqlValue::from(input.subject.as_str()),
            SqlValue::from(snippet.as_str()),
            SqlValue::from(input.body_text.as_str()),
            SqlValue::from(input.body_html.clone()),
            SqlValue::from(now_unix),
            SqlValue::from(draft_id),
            SqlValue::from(input.mailbox_id.as_str()),
            SqlValue::from(drafts_folder.as_str()),
        ],
    )
    .await?;

    Ok(DraftResult {
        id: draft_id.to_owned(),
        mailbox_id: input.mailbox_id.clone(),
        thread_id,
    })
}

/// Deletes a draft if it belongs to a mailbox in `send_scope` and is in a `drafts` folder.
pub async fn delete_draft(
    db: &dyn Database,
    send_scope: &MailboxScope,
    draft_id: &str,
) -> Result<bool> {
    if send_scope.mailbox_ids().is_empty() {
        return Ok(false);
    }
    let placeholders = std::iter::repeat_n("?", send_scope.mailbox_ids().len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "DELETE FROM messages
         WHERE id = ?
           AND mailbox_id IN ({placeholders})
           AND folder_id IN (SELECT id FROM folders WHERE slug = 'drafts')"
    );
    let mut params = Vec::with_capacity(send_scope.mailbox_ids().len() + 1);
    params.push(SqlValue::from(draft_id));
    for id in send_scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }
    let deleted = db.execute(&sql, &params).await?;
    Ok(deleted > 0)
}

/// Validates and archives a message, then dispatches it through the sender domain's provider.
pub async fn send_message(
    db: &dyn Database,
    store: &dyn ObjectStore,
    resolver: &dyn MailTransportResolver,
    send_scope: &MailboxScope,
    input: &SendInput,
    now_unix: i64,
) -> Result<SendResult> {
    send_message_inner(db, store, resolver, send_scope, input, None, now_unix).await
}

/// Sends a message using a verified mailbox alias as the From identity.
pub async fn send_message_from_alias(
    db: &dyn Database,
    store: &dyn ObjectStore,
    resolver: &dyn MailTransportResolver,
    send_scope: &MailboxScope,
    input: &SendInput,
    alias_id: &str,
    now_unix: i64,
) -> Result<SendResult> {
    let Some(alias) = db
        .query_one(
            "SELECT mailbox_id, address, display_name FROM mailbox_aliases WHERE id = ?",
            &[SqlValue::from(alias_id)],
        )
        .await?
    else {
        return Err(GolError::NotFound("mailbox alias not found".to_owned()));
    };
    if alias.text("mailbox_id")? != input.mailbox_id || !send_scope.contains(&input.mailbox_id) {
        return Err(GolError::Forbidden(
            "send permission denied for mailbox alias".to_owned(),
        ));
    }
    let mut identity = load_mailbox_identity(db, &input.mailbox_id).await?;
    identity.address = alias.text("address")?;
    let alias_name = alias.text("display_name")?;
    if !alias_name.is_empty() {
        identity.display_name = alias_name;
    }
    identity.domain = identity
        .address
        .split_once('@')
        .map_or_else(|| "localhost".to_owned(), |(_, domain)| domain.to_owned());
    send_message_inner(
        db,
        store,
        resolver,
        send_scope,
        input,
        Some(identity),
        now_unix,
    )
    .await
}

async fn send_message_inner(
    db: &dyn Database,
    store: &dyn ObjectStore,
    resolver: &dyn MailTransportResolver,
    send_scope: &MailboxScope,
    input: &SendInput,
    identity_override: Option<MailboxIdentity>,
    now_unix: i64,
) -> Result<SendResult> {
    input.validate()?;
    if !send_scope.contains(&input.mailbox_id) {
        return Err(GolError::Forbidden(
            "send permission denied for mailbox".to_owned(),
        ));
    }

    let identity = match identity_override {
        Some(identity) => identity,
        None => load_mailbox_identity(db, &input.mailbox_id).await?,
    };
    let sent_folder = find_folder_id(db, &input.mailbox_id, "sent").await?;
    let msg_id = generate_opaque_token("msg")?;
    let rfc_message_id = generate_rfc_message_id(&identity.domain)?;
    let references = build_references(input.references.as_deref(), input.in_reply_to.as_deref());
    let thread_id = resolve_thread_id(
        db,
        &input.mailbox_id,
        input.in_reply_to.as_deref(),
        references.as_deref(),
    )
    .await?;

    let raw_mime = build_outbound_mime(
        &identity.display_name,
        &identity.address,
        input,
        &rfc_message_id,
        references.as_deref(),
    )?;
    let max_bytes = load_general(db).await?.max_message_bytes();
    if raw_mime.len() > max_bytes {
        return Err(GolError::PayloadTooLarge { max_bytes });
    }

    let raw_storage_key = format!("outbound/{}/{msg_id}.eml", input.mailbox_id);
    store
        .put(&raw_storage_key, raw_mime.clone(), Some("message/rfc822"))
        .await?;

    let mut envelope_to = Vec::with_capacity(input.to.len() + input.cc.len() + input.bcc.len());
    envelope_to.extend(input.to.iter().map(|s| s.trim().to_owned()));
    envelope_to.extend(input.cc.iter().map(|s| s.trim().to_owned()));
    envelope_to.extend(input.bcc.iter().map(|s| s.trim().to_owned()));

    let receipt = resolver
        .send_for_domain(
            &identity.domain,
            OutboundEmail {
                envelope_from: identity.address.clone(),
                envelope_to,
                message_id: rfc_message_id.clone(),
                raw_mime,
            },
        )
        .await?;

    let to_joined = input.to.join(", ");
    let cc_joined = input.cc.join(", ");
    let bcc_joined = input.bcc.join(", ");
    let snippet = make_snippet(&input.body_text);

    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, cc_addresses, bcc_addresses, in_reply_to, references_header,
             raw_storage_key, subject, snippet, body_text, body_html, is_read, is_starred, received_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 0, ?)",
        &[
            SqlValue::from(msg_id.as_str()),
            SqlValue::from(input.mailbox_id.as_str()),
            SqlValue::from(sent_folder.as_str()),
            SqlValue::from(thread_id.as_str()),
            SqlValue::from(rfc_message_id.as_str()),
            SqlValue::from(identity.display_name.as_str()),
            SqlValue::from(identity.address.as_str()),
            SqlValue::from(to_joined.as_str()),
            SqlValue::from(cc_joined.as_str()),
            SqlValue::from(bcc_joined.as_str()),
            SqlValue::from(input.in_reply_to.clone()),
            SqlValue::from(references.clone()),
            SqlValue::from(raw_storage_key.as_str()),
            SqlValue::from(input.subject.trim()),
            SqlValue::from(snippet.as_str()),
            SqlValue::from(input.body_text.as_str()),
            SqlValue::from(input.body_html.clone()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    if let Some(ref draft_id) = input.draft_id {
        let _ = delete_draft(db, send_scope, draft_id).await;
    }

    Ok(SendResult {
        id: msg_id,
        thread_id,
        rfc_message_id,
        provider_message_id: receipt.provider_message_id,
        raw_storage_key,
    })
}
