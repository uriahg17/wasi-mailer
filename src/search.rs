//! Mailbox-scoped SQLite FTS5 full-text search.

use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::Result;
use wasi_forge::{Page, PageRequest};

use crate::access::MailboxScope;
use crate::repo::MessageSummary;

/// Converts untrusted user search text into a safe FTS5 prefix query (`"tok1"* AND "tok2"*`).
///
/// Returns `None` if the input contains no searchable alphanumeric tokens.
#[must_use]
pub fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '@' && c != '.')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .take(12)
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

/// Runs a paginated full-text search restricted strictly to `scope` (all authorized mailboxes).
pub async fn search_messages(
    db: &dyn Database,
    scope: &MailboxScope,
    raw_query: &str,
    page: PageRequest,
) -> Result<Page<MessageSummary>> {
    search_messages_scoped(db, scope, None, raw_query, page).await
}

/// Runs a paginated full-text search restricted to `scope`, optionally narrowed to a single
/// authorized `mailbox_id` (used for `Cmd+F` current-account search vs `Cmd+Shift+F` global search).
pub async fn search_messages_scoped(
    db: &dyn Database,
    scope: &MailboxScope,
    mailbox_id: Option<&str>,
    raw_query: &str,
    page: PageRequest,
) -> Result<Page<MessageSummary>> {
    let Some(fts_query) = sanitize_fts5_query(raw_query) else {
        return Ok(Page::new(Vec::new(), page, 0));
    };

    let target_ids: Vec<&str> = match mailbox_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(mb) => {
            if !scope.contains(mb) {
                return Ok(Page::new(Vec::new(), page, 0));
            }
            vec![mb]
        }
        None => scope.mailbox_ids().iter().map(String::as_str).collect(),
    };
    if target_ids.is_empty() {
        return Ok(Page::new(Vec::new(), page, 0));
    }

    let placeholders = std::iter::repeat_n("?", target_ids.len())
        .collect::<Vec<_>>()
        .join(", ");

    let count_sql = format!(
        "SELECT COUNT(*) AS cnt
         FROM messages_fts fts
         JOIN messages m ON m.id = fts.message_id
         WHERE messages_fts MATCH ? AND m.mailbox_id IN ({placeholders})"
    );
    let mut count_params = Vec::with_capacity(target_ids.len() + 1);
    count_params.push(SqlValue::from(fts_query.as_str()));
    for id in &target_ids {
        count_params.push(SqlValue::from(*id));
    }
    let total_i64 = db
        .query_one(&count_sql, &count_params)
        .await?
        .map(|r| r.i64("cnt"))
        .transpose()?
        .unwrap_or(0);
    let total = u64::try_from(total_i64.max(0)).unwrap_or(0);

    let list_sql = format!(
        "SELECT m.id, m.mailbox_id, m.folder_id, f.slug AS folder_slug, f.system_role AS folder_role, m.thread_id,
                m.sender_name, m.sender_address, m.subject, m.snippet,
                m.is_read, m.is_starred, m.snoozed_until, m.received_at,
                (SELECT COUNT(*) FROM attachments a WHERE a.message_id = m.id) AS attachment_count,
                (SELECT COUNT(*) FROM messages mt WHERE mt.mailbox_id = m.mailbox_id AND mt.thread_id = m.thread_id) AS thread_count,
                (SELECT COUNT(*) FROM message_opens mo WHERE mo.message_id = m.id) AS open_count,
                (SELECT MAX(mo.opened_at) FROM message_opens mo WHERE mo.message_id = m.id) AS last_opened_at,
                (SELECT COUNT(*) FROM follow_ups fu WHERE fu.message_id = m.id AND fu.status = 'triggered') AS follow_up_pending
         FROM messages_fts fts
         JOIN messages m ON m.id = fts.message_id
         JOIN folders f ON f.id = m.folder_id
         WHERE messages_fts MATCH ? AND m.mailbox_id IN ({placeholders})
         ORDER BY m.received_at DESC, m.id DESC
         LIMIT ? OFFSET ?"
    );
    let mut list_params = count_params;
    list_params.push(SqlValue::from(i64::from(page.per_page)));
    list_params.push(SqlValue::from(page.offset()));

    let rows = db.query(&list_sql, &list_params).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(MessageSummary {
            id: row.text("id")?,
            mailbox_id: row.text("mailbox_id")?,
            folder_id: row.text("folder_id")?,
            folder_slug: row.text("folder_slug")?,
            folder_role: row.opt_text("folder_role")?,
            thread_id: row.text("thread_id")?,
            thread_count: u64::try_from(row.i64("thread_count")?).unwrap_or(1),
            sender_name: row.text("sender_name")?,
            sender_address: row.text("sender_address")?,
            subject: row.text("subject")?,
            snippet: row.text("snippet")?,
            is_read: row.bool("is_read")?,
            is_starred: row.bool("is_starred")?,
            snoozed_until: row.opt_i64("snoozed_until")?,
            received_at: row.i64("received_at")?,
            delivery_status: None,
            attachment_count: u64::try_from(row.i64("attachment_count")?.max(0)).unwrap_or(0),
            open_count: u64::try_from(row.i64("open_count")?.max(0)).unwrap_or(0),
            last_opened_at: row.opt_i64("last_opened_at")?,
            follow_up_pending: row.i64("follow_up_pending")? > 0,
        });
    }

    Ok(Page::new(items, page, total))
}
