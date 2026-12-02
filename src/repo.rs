//! Typed domain models and `MailboxScope`-enforced database queries.

use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result};
use gol::{Page, PageRequest};
use serde::Serialize;

use crate::access::{MailboxScope, UserRole};
use crate::sanitize::sanitize_email_html_report;

/// Authenticated user record.
#[derive(Debug, Clone, Serialize)]
pub struct User {
    /// User ID.
    pub id: String,
    /// Login email address.
    pub email: String,
    /// Display name.
    pub display_name: String,
    /// Role (`admin` or `member`).
    pub role: UserRole,
    /// Whether the account is disabled.
    pub disabled: bool,
}

/// Internal user row including stored password hash for login verification.
#[derive(Debug, Clone)]
pub struct UserAuthRow {
    /// Public user fields.
    pub user: User,
    /// Stored `bcrypt` hash or `!passkey-only` sentinel.
    pub password_hash: String,
}

/// Mailbox folder summary with unread message count.
#[derive(Debug, Clone, Serialize)]
pub struct FolderSummary {
    /// Folder ID.
    pub id: String,
    /// Owning mailbox ID.
    pub mailbox_id: String,
    /// Owning mailbox address.
    pub mailbox_address: String,
    /// URL slug (`inbox`, `sent`, etc.).
    pub slug: String,
    /// Display name.
    pub name: String,
    /// Unread message count in this folder.
    pub unread_count: u64,
}

/// Message list item summary.
#[derive(Debug, Clone, Serialize)]
pub struct MessageSummary {
    /// Message ID.
    pub id: String,
    /// Owning mailbox ID.
    pub mailbox_id: String,
    /// Folder ID.
    pub folder_id: String,
    /// Folder slug.
    pub folder_slug: String,
    /// Thread ID.
    pub thread_id: String,
    /// Sender display name.
    pub sender_name: String,
    /// Sender email address.
    pub sender_address: String,
    /// Subject line.
    pub subject: String,
    /// Short preview snippet.
    pub snippet: String,
    /// Read flag.
    pub is_read: bool,
    /// Starred flag.
    pub is_starred: bool,
    /// Received timestamp (Unix seconds).
    pub received_at: i64,
    /// Number of attachments.
    pub attachment_count: u64,
}

/// Attachment metadata exposed on message detail responses.
#[derive(Debug, Clone, Serialize)]
pub struct AttachmentMeta {
    /// Attachment ID.
    pub id: String,
    /// Original filename.
    pub filename: String,
    /// MIME content type.
    pub content_type: String,
    /// Size in bytes.
    pub size_bytes: i64,
}

/// Internal attachment row including object-storage key.
#[derive(Debug, Clone)]
pub struct AttachmentRecord {
    /// Public metadata.
    pub meta: AttachmentMeta,
    /// Owning mailbox ID.
    pub mailbox_id: String,
    /// Object storage key.
    pub storage_key: String,
}

/// Full message detail with sanitized HTML and attachments.
#[derive(Debug, Clone, Serialize)]
pub struct MessageDetail {
    /// Summary metadata.
    pub summary: MessageSummary,
    /// Comma-separated recipient addresses.
    pub recipient_addresses: String,
    /// Plain-text body.
    pub body_text: String,
    /// Sanitized HTML body (tracking pixels blocked by default).
    pub body_html_sanitized: Option<String>,
    /// Number of remote `http(s)` images blocked when remote images are disabled.
    pub blocked_remote_images: usize,
    /// Attachment metadata list.
    pub attachments: Vec<AttachmentMeta>,
}

/// Accessible mailbox summary for Account Switcher and `Cmd+K` Command Palette.
#[derive(Debug, Clone, Serialize)]
pub struct MailboxSummary {
    /// Mailbox ID.
    pub id: String,
    /// Email address.
    pub address: String,
    /// Display name.
    pub display_name: String,
    /// Whether this is a shared mailbox.
    pub is_shared: bool,
    /// Caller's permission level (`read_only`, `send_on_behalf`, `send_as`, `full_access`).
    pub permission: String,
    /// Unread count across Inbox for this mailbox.
    pub unread_count: u64,
}

/// Returns `true` only for safe MIME types that may be previewed inline with `nosniff`.
///
/// Explicitly excludes `image/svg+xml`, `text/html`, and script types to prevent same-origin XSS.
#[must_use]
pub fn is_safe_inline_mime(content_type: &str) -> bool {
    let base = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/webp"
            | "image/gif"
            | "application/pdf"
            | "text/plain"
            | "text/csv"
            | "text/markdown"
            | "application/json"
            | "audio/mpeg"
            | "audio/wav"
            | "audio/ogg"
            | "video/mp4"
            | "video/webm"
    )
}

/// Looks up a user by email for login.
pub async fn find_user_for_login(db: &dyn Database, email: &str) -> Result<Option<UserAuthRow>> {
    let normalized = email.trim().to_ascii_lowercase();
    let Some(row) = db
        .query_one(
            "SELECT id, email, display_name, password_hash, role, disabled FROM users WHERE lower(email) = ?",
            &[SqlValue::from(normalized)],
        )
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(UserAuthRow {
        user: User {
            id: row.text("id")?,
            email: row.text("email")?,
            display_name: row.text("display_name")?,
            role: UserRole::parse(&row.text("role")?),
            disabled: row.bool("disabled")?,
        },
        password_hash: row.text("password_hash")?,
    }))
}

/// Looks up an active user by ID.
pub async fn find_user_by_id(db: &dyn Database, user_id: &str) -> Result<Option<User>> {
    let Some(row) = db
        .query_one(
            "SELECT id, email, display_name, role, disabled FROM users WHERE id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(User {
        id: row.text("id")?,
        email: row.text("email")?,
        display_name: row.text("display_name")?,
        role: UserRole::parse(&row.text("role")?),
        disabled: row.bool("disabled")?,
    }))
}

fn in_placeholders(len: usize) -> String {
    std::iter::repeat_n("?", len).collect::<Vec<_>>().join(", ")
}

/// Lists all folders within `scope`, including unread counts.
pub async fn list_folders(db: &dyn Database, scope: &MailboxScope) -> Result<Vec<FolderSummary>> {
    if scope.mailbox_ids().is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let sql = format!(
        "SELECT f.id, f.mailbox_id, mb.address AS mailbox_address, f.slug, f.name,
                (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id AND m.is_read = 0) AS unread_count
         FROM folders f
         JOIN mailboxes mb ON mb.id = f.mailbox_id
         WHERE f.mailbox_id IN ({placeholders})
         ORDER BY mb.is_shared ASC, mb.address ASC, f.sort_order ASC, f.name ASC"
    );
    let params: Vec<SqlValue> = scope
        .mailbox_ids()
        .iter()
        .map(|id| SqlValue::from(id.as_str()))
        .collect();
    let rows = db.query(&sql, &params).await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(FolderSummary {
            id: row.text("id")?,
            mailbox_id: row.text("mailbox_id")?,
            mailbox_address: row.text("mailbox_address")?,
            slug: row.text("slug")?,
            name: row.text("name")?,
            unread_count: u64::try_from(row.i64("unread_count")?).unwrap_or(0),
        });
    }
    Ok(out)
}

/// Lists paginated messages within `scope`, optionally filtered by `folder_slug` and `mailbox_id`.
pub async fn list_messages(
    db: &dyn Database,
    scope: &MailboxScope,
    folder_slug: Option<&str>,
    mailbox_id: Option<&str>,
    page_req: PageRequest,
) -> Result<Page<MessageSummary>> {
    if scope.mailbox_ids().is_empty() {
        return Ok(Page::new(Vec::new(), page_req, 0));
    }

    let scoped_ids: Vec<&str> = match mailbox_id {
        Some(requested) => {
            if !scope.contains(requested) {
                return Err(GolError::Forbidden("mailbox access denied".to_owned()));
            }
            vec![requested]
        }
        None => scope.mailbox_ids().iter().map(String::as_str).collect(),
    };

    let placeholders = in_placeholders(scoped_ids.len());
    let mut where_clause = format!("m.mailbox_id IN ({placeholders})");
    let mut base_params: Vec<SqlValue> = scoped_ids.iter().map(|id| SqlValue::from(*id)).collect();

    if let Some(slug) = folder_slug
        && !slug.is_empty()
    {
        where_clause.push_str(" AND f.slug = ?");
        base_params.push(SqlValue::from(slug));
    }

    let count_sql = format!(
        "SELECT COUNT(*) AS total
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         WHERE {where_clause}"
    );
    let total = db
        .query_one(&count_sql, &base_params)
        .await?
        .and_then(|r| r.i64("total").ok())
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0);

    let list_sql = format!(
        "SELECT m.id, m.mailbox_id, m.folder_id, f.slug AS folder_slug, m.thread_id,
                m.sender_name, m.sender_address, m.subject, m.snippet,
                m.is_read, m.is_starred, m.received_at,
                (SELECT COUNT(*) FROM attachments a WHERE a.message_id = m.id) AS attachment_count
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         WHERE {where_clause}
         ORDER BY m.received_at DESC
         LIMIT ? OFFSET ?"
    );
    let mut list_params = base_params;
    list_params.push(SqlValue::from(page_req.limit()));
    list_params.push(SqlValue::from(page_req.offset()));

    let rows = db.query(&list_sql, &list_params).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(MessageSummary {
            id: row.text("id")?,
            mailbox_id: row.text("mailbox_id")?,
            folder_id: row.text("folder_id")?,
            folder_slug: row.text("folder_slug")?,
            thread_id: row.text("thread_id")?,
            sender_name: row.text("sender_name")?,
            sender_address: row.text("sender_address")?,
            subject: row.text("subject")?,
            snippet: row.text("snippet")?,
            is_read: row.bool("is_read")?,
            is_starred: row.bool("is_starred")?,
            received_at: row.i64("received_at")?,
            attachment_count: u64::try_from(row.i64("attachment_count")?).unwrap_or(0),
        });
    }

    Ok(Page::new(items, page_req, total))
}

/// Fetches a message detail with remote images blocked by default.
pub async fn get_message_detail(
    db: &dyn Database,
    scope: &MailboxScope,
    message_id: &str,
) -> Result<Option<MessageDetail>> {
    get_message_detail_with_options(db, scope, message_id, false).await
}

/// Fetches a message detail within `scope`, optionally allowing remote `http(s)` images.
pub async fn get_message_detail_with_options(
    db: &dyn Database,
    scope: &MailboxScope,
    message_id: &str,
    allow_remote_images: bool,
) -> Result<Option<MessageDetail>> {
    if scope.mailbox_ids().is_empty() {
        return Ok(None);
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let sql = format!(
        "SELECT m.id, m.mailbox_id, m.folder_id, f.slug AS folder_slug, m.thread_id,
                m.sender_name, m.sender_address, m.recipient_addresses, m.subject,
                m.snippet, m.body_text, m.body_html, m.is_read, m.is_starred, m.received_at
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         WHERE m.id = ? AND m.mailbox_id IN ({placeholders})"
    );
    let mut params = Vec::with_capacity(scope.mailbox_ids().len() + 1);
    params.push(SqlValue::from(message_id));
    for id in scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }

    let Some(row) = db.query_one(&sql, &params).await? else {
        return Ok(None);
    };

    let att_rows = db
        .query(
            "SELECT id, filename, content_type, size_bytes FROM attachments WHERE message_id = ? ORDER BY filename ASC",
            &[SqlValue::from(message_id)],
        )
        .await?;
    let mut attachments = Vec::with_capacity(att_rows.len());
    for a in att_rows {
        attachments.push(AttachmentMeta {
            id: a.text("id")?,
            filename: a.text("filename")?,
            content_type: a.text("content_type")?,
            size_bytes: a.i64("size_bytes")?,
        });
    }

    let (body_html_sanitized, blocked_remote_images) = match row.opt_text("body_html")? {
        Some(html) => {
            let report = sanitize_email_html_report(&html, allow_remote_images);
            (Some(report.html), report.blocked_remote_images)
        }
        None => (None, 0),
    };

    let summary = MessageSummary {
        id: row.text("id")?,
        mailbox_id: row.text("mailbox_id")?,
        folder_id: row.text("folder_id")?,
        folder_slug: row.text("folder_slug")?,
        thread_id: row.text("thread_id")?,
        sender_name: row.text("sender_name")?,
        sender_address: row.text("sender_address")?,
        subject: row.text("subject")?,
        snippet: row.text("snippet")?,
        is_read: row.bool("is_read")?,
        is_starred: row.bool("is_starred")?,
        received_at: row.i64("received_at")?,
        attachment_count: attachments.len() as u64,
    };

    Ok(Some(MessageDetail {
        summary,
        recipient_addresses: row.text("recipient_addresses")?,
        body_text: row.text("body_text")?,
        body_html_sanitized,
        blocked_remote_images,
        attachments,
    }))
}

/// Lists all mailboxes accessible to `user_id` with unread counts and permission level.
pub async fn list_accessible_mailboxes(
    db: &dyn Database,
    user_id: &str,
) -> Result<Vec<MailboxSummary>> {
    let rows = db
        .query(
            "SELECT mb.id, mb.address, mb.display_name, mb.is_shared, mm.permission,
                    (SELECT COUNT(*) FROM messages m
                     JOIN folders f ON f.id = m.folder_id
                     WHERE m.mailbox_id = mb.id AND f.slug = 'inbox' AND m.is_read = 0) AS unread_count
             FROM mailboxes mb
             JOIN mailbox_members mm ON mm.mailbox_id = mb.id
             WHERE mm.user_id = ?
             ORDER BY mb.is_shared ASC, mb.address ASC",
            &[SqlValue::from(user_id)],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(MailboxSummary {
            id: r.text("id")?,
            address: r.text("address")?,
            display_name: r.text("display_name")?,
            is_shared: r.bool("is_shared")?,
            permission: r.text("permission")?,
            unread_count: u64::try_from(r.i64("unread_count")?.max(0)).unwrap_or(0),
        });
    }
    Ok(out)
}

/// Marks a message read or unread within `scope`.
pub async fn set_message_read(
    db: &dyn Database,
    scope: &MailboxScope,
    message_id: &str,
    is_read: bool,
) -> Result<bool> {
    if scope.mailbox_ids().is_empty() {
        return Ok(false);
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let sql =
        format!("UPDATE messages SET is_read = ? WHERE id = ? AND mailbox_id IN ({placeholders})");
    let mut params = Vec::with_capacity(scope.mailbox_ids().len() + 2);
    params.push(SqlValue::from(is_read));
    params.push(SqlValue::from(message_id));
    for id in scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }
    Ok(db.execute(&sql, &params).await? > 0)
}

/// Stars or unstars a message within `scope`.
pub async fn set_message_starred(
    db: &dyn Database,
    scope: &MailboxScope,
    message_id: &str,
    is_starred: bool,
) -> Result<bool> {
    if scope.mailbox_ids().is_empty() {
        return Ok(false);
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let sql = format!(
        "UPDATE messages SET is_starred = ? WHERE id = ? AND mailbox_id IN ({placeholders})"
    );
    let mut params = Vec::with_capacity(scope.mailbox_ids().len() + 2);
    params.push(SqlValue::from(is_starred));
    params.push(SqlValue::from(message_id));
    for id in scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }
    Ok(db.execute(&sql, &params).await? > 0)
}

/// Moves a message to a target folder slug (e.g. `archive`, `trash`, `inbox`) within its own mailbox.
pub async fn move_message_to_folder(
    db: &dyn Database,
    scope: &MailboxScope,
    message_id: &str,
    target_slug: &str,
) -> Result<bool> {
    if scope.mailbox_ids().is_empty() {
        return Ok(false);
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let find_sql =
        format!("SELECT mailbox_id FROM messages WHERE id = ? AND mailbox_id IN ({placeholders})");
    let mut params = Vec::with_capacity(scope.mailbox_ids().len() + 1);
    params.push(SqlValue::from(message_id));
    for id in scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }
    let Some(row) = db.query_one(&find_sql, &params).await? else {
        return Ok(false);
    };
    let mailbox_id = row.text("mailbox_id")?;
    let Some(folder) = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = ? AND slug = ?",
            &[
                SqlValue::from(mailbox_id.as_str()),
                SqlValue::from(target_slug),
            ],
        )
        .await?
    else {
        return Ok(false);
    };
    let folder_id = folder.text("id")?;
    let updated = db
        .execute(
            "UPDATE messages SET folder_id = ? WHERE id = ? AND mailbox_id = ?",
            &[
                SqlValue::from(folder_id.as_str()),
                SqlValue::from(message_id),
                SqlValue::from(mailbox_id.as_str()),
            ],
        )
        .await?;
    Ok(updated > 0)
}

/// Fetches an attachment record if its owning mailbox is in `scope`.
pub async fn get_attachment(
    db: &dyn Database,
    scope: &MailboxScope,
    attachment_id: &str,
) -> Result<Option<AttachmentRecord>> {
    if scope.mailbox_ids().is_empty() {
        return Ok(None);
    }
    let placeholders = in_placeholders(scope.mailbox_ids().len());
    let sql = format!(
        "SELECT id, mailbox_id, filename, content_type, size_bytes, storage_key
         FROM attachments
         WHERE id = ? AND mailbox_id IN ({placeholders})"
    );
    let mut params = Vec::with_capacity(scope.mailbox_ids().len() + 1);
    params.push(SqlValue::from(attachment_id));
    for id in scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }

    let Some(row) = db.query_one(&sql, &params).await? else {
        return Ok(None);
    };
    Ok(Some(AttachmentRecord {
        meta: AttachmentMeta {
            id: row.text("id")?,
            filename: row.text("filename")?,
            content_type: row.text("content_type")?,
            size_bytes: row.i64("size_bytes")?,
        },
        mailbox_id: row.text("mailbox_id")?,
        storage_key: row.text("storage_key")?,
    }))
}
