//! Outbound drafts, `mail-builder` MIME assembly, send permissions, and persistence.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use mail_builder::MessageBuilder;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result, ValidationErrors};
use wasi_forge::mail::OutboundEmail;
use wasi_forge::storage::ObjectStore;
use wasi_forge::validation::{Validate, finish_validation, is_valid_email};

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
    /// Attachments retained with this draft.
    #[serde(default)]
    pub attachments: Vec<SendAttachment>,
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
    /// User-selected binary attachments, including inline CID images.
    #[serde(default)]
    pub attachments: Vec<SendAttachment>,
    /// Optional `In-Reply-To` Message-ID for threading replies.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// Optional `References` header for threading replies.
    #[serde(default)]
    pub references: Option<String>,
    /// Optional existing draft ID to remove once sent.
    #[serde(default)]
    pub draft_id: Option<String>,
    /// Whether this message should include an open-tracking pixel.
    #[serde(default)]
    pub track_opens: Option<bool>,
    /// Number of days before an unanswered send is resurfaced.
    #[serde(default)]
    pub follow_up_days: Option<u8>,
    /// Trusted application origin supplied by the authenticated route.
    #[serde(skip)]
    pub tracking_base_url: Option<String>,
}

/// Binary attachment included in a composed message.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SendAttachment {
    /// Display filename.
    pub filename: String,
    /// MIME content type.
    pub content_type: String,
    /// Optional content ID for inline MIME parts.
    #[serde(default)]
    pub content_id: Option<String>,
    /// Standard-base64 encoded attachment bytes.
    pub data_base64: String,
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
        if self.attachments.len() > 20 {
            errors.add("attachments", "no more than 20 attachments are allowed");
        }
        if self
            .follow_up_days
            .is_some_and(|days| !matches!(days, 1 | 3 | 7))
        {
            errors.add("follow_up_days", "must be 1, 3, or 7 days");
        }
        let mut total_attachment_bytes = 0_usize;
        for attachment in &self.attachments {
            if attachment.filename.trim().is_empty()
                || attachment.filename.contains(['\r', '\n'])
                || !attachment
                    .content_type
                    .split_once('/')
                    .is_some_and(|(kind, subtype)| {
                        !kind.is_empty()
                            && !subtype.is_empty()
                            && kind.chars().chain(subtype.chars()).all(|character| {
                                character.is_ascii_alphanumeric() || ".+-".contains(character)
                            })
                    })
            {
                errors.add("attachments", "invalid attachment metadata");
            }
            if attachment.content_id.as_deref().is_some_and(|content_id| {
                content_id.is_empty()
                    || content_id.contains(['\r', '\n', '<', '>'])
                    || !content_id.chars().all(|character| {
                        character.is_ascii_alphanumeric() || ".@_-".contains(character)
                    })
            }) {
                errors.add("attachments", "invalid inline content ID");
            }
            match STANDARD.decode(&attachment.data_base64) {
                Ok(bytes) => {
                    total_attachment_bytes = total_attachment_bytes.saturating_add(bytes.len())
                }
                Err(_) => errors.add("attachments", "attachment data must be valid base64"),
            }
        }
        if total_attachment_bytes > 20 * 1024 * 1024 {
            errors.add("attachments", "attachments exceed the 20 MiB limit");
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
    /// Delivery state after the message has been queued.
    pub status: String,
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
        return Err(ForgeError::NotFound("mailbox not found".to_owned()));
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
        return Err(ForgeError::Internal(format!(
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
    for attachment in &input.attachments {
        let data = STANDARD
            .decode(&attachment.data_base64)
            .map_err(|_| ForgeError::BadRequest("invalid attachment data".to_owned()))?;
        builder = if let Some(content_id) = attachment.content_id.as_deref() {
            builder.inline(attachment.content_type.as_str(), content_id, data)
        } else {
            builder.attachment(
                attachment.content_type.as_str(),
                attachment.filename.as_str(),
                data,
            )
        };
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
        .map_err(|e| ForgeError::Internal(format!("mime build failed: {e}")))?;
    Ok(Bytes::from(raw))
}

/// Saves a new draft into the mailbox's `drafts` folder (requires send-capable `scope`).
pub async fn save_draft(
    db: &dyn Database,
    store: &dyn ObjectStore,
    send_scope: &MailboxScope,
    input: &DraftInput,
    now_unix: i64,
) -> Result<DraftResult> {
    if !send_scope.contains(&input.mailbox_id) {
        return Err(ForgeError::Forbidden(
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
    replace_draft_attachments(
        db,
        store,
        &draft_id,
        &input.mailbox_id,
        &input.attachments,
        now_unix,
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
    store: &dyn ObjectStore,
    send_scope: &MailboxScope,
    draft_id: &str,
    input: &DraftInput,
    now_unix: i64,
) -> Result<DraftResult> {
    if !send_scope.contains(&input.mailbox_id) {
        return Err(ForgeError::Forbidden(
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
        return Err(ForgeError::NotFound("draft not found".to_owned()));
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
    replace_draft_attachments(
        db,
        store,
        draft_id,
        &input.mailbox_id,
        &input.attachments,
        now_unix,
    )
    .await?;

    Ok(DraftResult {
        id: draft_id.to_owned(),
        mailbox_id: input.mailbox_id.clone(),
        thread_id,
    })
}

async fn replace_draft_attachments(
    db: &dyn Database,
    store: &dyn ObjectStore,
    draft_id: &str,
    mailbox_id: &str,
    attachments: &[SendAttachment],
    now_unix: i64,
) -> Result<()> {
    if attachments.len() > 20 {
        return Err(ForgeError::BadRequest(
            "no more than 20 attachments are allowed".to_owned(),
        ));
    }
    let max_bytes = load_general(db).await?.max_message_bytes();
    let mut decoded = Vec::with_capacity(attachments.len());
    let mut total_bytes = 0_usize;
    for attachment in attachments {
        if attachment.filename.trim().is_empty()
            || attachment.filename.contains(['\r', '\n'])
            || !attachment.content_type.contains('/')
        {
            return Err(ForgeError::BadRequest(
                "invalid attachment metadata".to_owned(),
            ));
        }
        let bytes = STANDARD
            .decode(&attachment.data_base64)
            .map_err(|_| ForgeError::BadRequest("invalid attachment data".to_owned()))?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > max_bytes {
            return Err(ForgeError::PayloadTooLarge { max_bytes });
        }
        decoded.push(bytes);
    }
    for row in db
        .query(
            "SELECT storage_key FROM attachments WHERE message_id = ?",
            &[SqlValue::from(draft_id)],
        )
        .await?
    {
        store.delete(&row.text("storage_key")?).await?;
    }
    db.execute(
        "DELETE FROM attachments WHERE message_id = ?",
        &[SqlValue::from(draft_id)],
    )
    .await?;
    for (attachment, bytes) in attachments.iter().zip(decoded) {
        let attachment_id = generate_opaque_token("att")?;
        let storage_key = format!("attachments/{mailbox_id}/{draft_id}/{attachment_id}");
        store
            .put(
                &storage_key,
                Bytes::from(bytes.clone()),
                Some(&attachment.content_type),
            )
            .await?;
        db.execute(
            "INSERT INTO attachments
             (id, message_id, mailbox_id, filename, content_type, content_id, size_bytes, storage_key, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(attachment_id.as_str()),
                SqlValue::from(draft_id),
                SqlValue::from(mailbox_id),
                SqlValue::from(attachment.filename.as_str()),
                SqlValue::from(attachment.content_type.as_str()),
                SqlValue::from(attachment.content_id.clone()),
                SqlValue::from(i64::try_from(bytes.len()).unwrap_or(i64::MAX)),
                SqlValue::from(storage_key.as_str()),
                SqlValue::from(now_unix),
            ],
        ).await?;
    }
    Ok(())
}

/// Deletes a draft if it belongs to a mailbox in `send_scope` and is in a `drafts` folder.
pub async fn delete_draft(
    db: &dyn Database,
    store: &dyn ObjectStore,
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
    let attachment_sql = format!(
        "SELECT storage_key FROM attachments WHERE message_id = ? AND mailbox_id IN ({placeholders})"
    );
    let mut attachment_params = Vec::with_capacity(send_scope.mailbox_ids().len() + 1);
    attachment_params.push(SqlValue::from(draft_id));
    attachment_params.extend(
        send_scope
            .mailbox_ids()
            .iter()
            .map(|mailbox_id| SqlValue::from(mailbox_id.as_str())),
    );
    let attachment_keys = db.query(&attachment_sql, &attachment_params).await?;
    let deleted = db.execute(&sql, &params).await?;
    if deleted > 0 {
        for row in attachment_keys {
            store.delete(&row.text("storage_key")?).await?;
        }
    }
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
        return Err(ForgeError::NotFound("mailbox alias not found".to_owned()));
    };
    if alias.text("mailbox_id")? != input.mailbox_id || !send_scope.contains(&input.mailbox_id) {
        return Err(ForgeError::Forbidden(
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
    _resolver: &dyn MailTransportResolver,
    send_scope: &MailboxScope,
    input: &SendInput,
    identity_override: Option<MailboxIdentity>,
    now_unix: i64,
) -> Result<SendResult> {
    input.validate()?;
    if !send_scope.contains(&input.mailbox_id) {
        return Err(ForgeError::Forbidden(
            "send permission denied for mailbox".to_owned(),
        ));
    }

    let identity = match identity_override {
        Some(identity) => identity,
        None => load_mailbox_identity(db, &input.mailbox_id).await?,
    };
    let provider = db
        .query_one(
            "SELECT sending_provider FROM domains WHERE lower(name) = lower(?)",
            &[SqlValue::from(identity.domain.as_str())],
        )
        .await?
        .map(|row| row.text("sending_provider"))
        .transpose()?
        .unwrap_or_else(|| "memory".to_owned());
    if provider.is_empty() || provider == "none" {
        return Err(ForgeError::BadRequest(format!(
            "no sending provider is configured for `{}`",
            identity.domain
        )));
    }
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

    let mut outbound_input = input.clone();
    let tracking_token = if input.track_opens == Some(true) {
        input.tracking_base_url.as_deref().map(|base_url| {
            generate_opaque_token("open").map(|token| {
                let base_url = base_url.trim_end_matches('/');
                let pixel = format!(
                    r#"<img src="{base_url}/t/{token}.gif" width="1" height="1" alt="" aria-hidden="true">"#
                );
                outbound_input.body_html = Some(format!(
                    "{}{}",
                    outbound_input.body_html.as_deref().unwrap_or_default(),
                    pixel
                ));
                token
            })
        }).transpose()?
    } else {
        None
    };
    let raw_mime = build_outbound_mime(
        &identity.display_name,
        &identity.address,
        &outbound_input,
        &rfc_message_id,
        references.as_deref(),
    )?;
    let max_bytes = load_general(db).await?.max_message_bytes();
    if raw_mime.len() > max_bytes {
        return Err(ForgeError::PayloadTooLarge { max_bytes });
    }

    let raw_storage_key = format!("outbound/{}/{msg_id}.eml", input.mailbox_id);
    store
        .put(&raw_storage_key, raw_mime.clone(), Some("message/rfc822"))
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
            SqlValue::from(outbound_input.body_html.clone()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    let mailbox_users = db
        .query(
            "SELECT user_id FROM mailbox_members WHERE mailbox_id = ?",
            &[SqlValue::from(input.mailbox_id.as_str())],
        )
        .await?;
    for member in mailbox_users {
        let user_id = member.text("user_id")?;
        for recipient in input.to.iter().chain(&input.cc).chain(&input.bcc) {
            crate::pim::upsert_contact_from_message(db, &user_id, recipient, recipient, now_unix)
                .await?;
        }
    }
    if let Some(token) = tracking_token {
        let token_hash = hex::encode(sha2::Sha256::digest(token.as_bytes()));
        db.execute(
            "INSERT INTO message_tracking (message_id, token_hash, created_at) VALUES (?, ?, ?)",
            &[
                SqlValue::from(msg_id.as_str()),
                SqlValue::from(token_hash.as_str()),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    }
    if let Some(days) = input.follow_up_days {
        let follow_up_id = generate_opaque_token("follow")?;
        db.execute(
            "INSERT INTO follow_ups
             (id, message_id, mailbox_id, thread_id, due_at, status, created_at, triggered_at)
             VALUES (?, ?, ?, ?, ?, 'pending', ?, NULL)",
            &[
                SqlValue::from(follow_up_id.as_str()),
                SqlValue::from(msg_id.as_str()),
                SqlValue::from(input.mailbox_id.as_str()),
                SqlValue::from(thread_id.as_str()),
                SqlValue::from(now_unix.saturating_add(i64::from(days) * 86_400)),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    }
    for attachment in &input.attachments {
        let bytes = STANDARD
            .decode(&attachment.data_base64)
            .map_err(|_| ForgeError::BadRequest("invalid attachment data".to_owned()))?;
        let attachment_id = generate_opaque_token("att")?;
        let storage_key = format!("attachments/{}/{msg_id}/{attachment_id}", input.mailbox_id);
        store
            .put(
                &storage_key,
                Bytes::from(bytes.clone()),
                Some(attachment.content_type.as_str()),
            )
            .await?;
        db.execute(
            "INSERT INTO attachments
             (id, message_id, mailbox_id, filename, content_type, size_bytes, storage_key, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(attachment_id.as_str()),
                SqlValue::from(msg_id.as_str()),
                SqlValue::from(input.mailbox_id.as_str()),
                SqlValue::from(attachment.filename.as_str()),
                SqlValue::from(attachment.content_type.as_str()),
                SqlValue::from(i64::try_from(bytes.len()).unwrap_or(i64::MAX)),
                SqlValue::from(storage_key.as_str()),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    }
    db.execute(
        "INSERT INTO outbound_jobs
            (message_id, provider, status, attempts, last_error, provider_message_id,
             next_attempt_at, created_at, updated_at)
         VALUES (?, ?, 'queued', 0, NULL, NULL, ?, ?, ?)",
        &[
            SqlValue::from(msg_id.as_str()),
            SqlValue::from(provider),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    if let Some(ref draft_id) = input.draft_id {
        let _ = delete_draft(db, store, send_scope, draft_id).await;
    }

    Ok(SendResult {
        id: msg_id,
        thread_id,
        rfc_message_id,
        provider_message_id: String::new(),
        status: "queued".to_owned(),
        raw_storage_key,
    })
}

/// Processes one queued outbound message and persists provider success or retry state.
pub async fn process_outbound_job(
    db: &dyn Database,
    store: &dyn ObjectStore,
    resolver: &dyn MailTransportResolver,
    message_id: &str,
    now_unix: i64,
) -> Result<String> {
    let claimed = db
        .execute(
            "UPDATE outbound_jobs SET status = 'sending', attempts = attempts + 1, updated_at = ?
             WHERE message_id = ? AND status IN ('queued', 'pending')
               AND (next_attempt_at IS NULL OR next_attempt_at <= ?)",
            &[
                SqlValue::from(now_unix),
                SqlValue::from(message_id),
                SqlValue::from(now_unix),
            ],
        )
        .await?;
    if claimed == 0 {
        let Some(row) = db
            .query_one(
                "SELECT status FROM outbound_jobs WHERE message_id = ?",
                &[SqlValue::from(message_id)],
            )
            .await?
        else {
            return Err(ForgeError::NotFound("outbound job not found".to_owned()));
        };
        return row.text("status");
    }
    let Some(row) = db
        .query_one(
            "SELECT m.raw_storage_key, m.sender_address, m.recipient_addresses,
                    m.cc_addresses, m.bcc_addresses, m.rfc_message_id, j.attempts
             FROM messages m
             JOIN outbound_jobs j ON j.message_id = m.id
             WHERE m.id = ?",
            &[SqlValue::from(message_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound(
            "outbound message not found".to_owned(),
        ));
    };
    let attempt = usize::try_from(row.i64("attempts")?).unwrap_or(usize::MAX);
    let raw_key = row.text("raw_storage_key")?;
    let delivery = async {
        let raw = store
            .get(&raw_key)
            .await?
            .ok_or_else(|| ForgeError::NotFound("outbound MIME object not found".to_owned()))?;
        let sender = row.text("sender_address")?;
        let domain = sender
            .rsplit_once('@')
            .map(|(_, domain)| domain.to_ascii_lowercase())
            .ok_or_else(|| ForgeError::BadRequest("invalid outbound sender domain".to_owned()))?;
        let recipients = [
            row.text("recipient_addresses")?,
            row.text("cc_addresses")?,
            row.text("bcc_addresses")?,
        ]
        .into_iter()
        .flat_map(|addresses| {
            addresses
                .split(',')
                .map(str::trim)
                .filter(|address| !address.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
        resolver
            .send_for_domain(
                &domain,
                OutboundEmail {
                    envelope_from: sender,
                    envelope_to: recipients,
                    message_id: row.text("rfc_message_id")?,
                    raw_mime: raw.bytes,
                },
            )
            .await
    }
    .await;
    match delivery {
        Ok(receipt) => {
            db.execute(
                "UPDATE outbound_jobs
                 SET status = 'sent', provider_message_id = ?, last_error = NULL,
                     next_attempt_at = NULL, updated_at = ?
                 WHERE message_id = ?",
                &[
                    SqlValue::from(receipt.provider_message_id),
                    SqlValue::from(now_unix),
                    SqlValue::from(message_id),
                ],
            )
            .await?;
            db.execute(
                "UPDATE messages
                 SET folder_id = (
                     SELECT sent.id FROM folders sent
                     WHERE sent.mailbox_id = messages.mailbox_id AND sent.slug = 'sent'
                 )
                 WHERE id = ? AND folder_id IN (
                     SELECT scheduled.id FROM folders scheduled
                     WHERE scheduled.mailbox_id = messages.mailbox_id AND scheduled.slug = 'scheduled'
                 )",
                &[SqlValue::from(message_id)],
            )
            .await?;
            Ok("sent".to_owned())
        }
        Err(error) => {
            let backoff = [60_i64, 300, 1_800, 7_200, 21_600];
            let retry_delay = attempt
                .checked_sub(1)
                .and_then(|index| backoff.get(index))
                .copied();
            let next_attempt_at = retry_delay.map(|delay| now_unix.saturating_add(delay));
            let status = if next_attempt_at.is_some() {
                "queued"
            } else {
                "failed"
            };
            let mut last_error = error.public_message();
            if last_error.len() > 512 {
                last_error = last_error.chars().take(512).collect();
            }
            db.execute(
                "UPDATE outbound_jobs
                 SET status = ?, last_error = ?, next_attempt_at = ?, updated_at = ?
                 WHERE message_id = ?",
                &[
                    SqlValue::from(status),
                    SqlValue::from(last_error),
                    SqlValue::from(next_attempt_at),
                    SqlValue::from(now_unix),
                    SqlValue::from(message_id),
                ],
            )
            .await?;
            Ok(status.to_owned())
        }
    }
}

/// Processes due outbound jobs in FIFO order, capped for one worker tick.
pub async fn process_due_outbound_jobs(
    db: &dyn Database,
    store: &dyn ObjectStore,
    resolver: &dyn MailTransportResolver,
    now_unix: i64,
    limit: u32,
) -> Result<usize> {
    let rows = db
        .query(
            "SELECT message_id FROM outbound_jobs
             WHERE status IN ('queued', 'pending')
               AND (next_attempt_at IS NULL OR next_attempt_at <= ?)
             ORDER BY COALESCE(next_attempt_at, created_at), created_at
             LIMIT ?",
            &[
                SqlValue::from(now_unix),
                SqlValue::from(i64::from(limit.max(1))),
            ],
        )
        .await?;
    let mut processed = 0;
    for row in rows {
        let message_id = row.text("message_id")?;
        process_outbound_job(db, store, resolver, &message_id, now_unix).await?;
        processed += 1;
    }
    Ok(processed)
}

/// Requeues a failed message when it is in the caller's send-capable mailbox scope.
pub async fn retry_outbound_job(
    db: &dyn Database,
    mailbox_ids: &[String],
    message_id: &str,
    now_unix: i64,
) -> Result<bool> {
    if mailbox_ids.is_empty() {
        return Ok(false);
    }
    let Some(row) = db
        .query_one(
            "SELECT m.mailbox_id, j.status
             FROM messages m JOIN outbound_jobs j ON j.message_id = m.id
             WHERE m.id = ?",
            &[SqlValue::from(message_id)],
        )
        .await?
    else {
        return Ok(false);
    };
    let mailbox_id = row.text("mailbox_id")?;
    if !mailbox_ids.iter().any(|id| id == &mailbox_id) {
        return Ok(false);
    }
    if row.text("status")? != "failed" {
        return Err(ForgeError::BadRequest(
            "only failed outbound messages can be retried".to_owned(),
        ));
    }
    let updated = db
        .execute(
            "UPDATE outbound_jobs
             SET status = 'queued', attempts = 0, last_error = NULL,
                 next_attempt_at = ?, updated_at = ?
             WHERE message_id = ? AND status = 'failed'",
            &[
                SqlValue::from(now_unix),
                SqlValue::from(now_unix),
                SqlValue::from(message_id),
            ],
        )
        .await?;
    Ok(updated > 0)
}
