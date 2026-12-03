//! Clean-room RFC 5322 email threading, subject normalization, and Message-ID helpers.

use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::Result;

/// Normalizes an email subject by repeatedly stripping leading `Re:`, `Fwd:`, and `Fw:` prefixes
/// (case-insensitively) and collapsing outer whitespace.
#[must_use]
pub fn normalize_subject(subject: &str) -> String {
    let mut current = subject.trim();
    loop {
        let lower = current.to_ascii_lowercase();
        let next = if lower.starts_with("re:") {
            Some(&current[3..])
        } else if lower.starts_with("fwd:") {
            Some(&current[4..])
        } else if lower.starts_with("fw:") {
            Some(&current[3..])
        } else {
            None
        };
        match next {
            Some(rest) => current = rest.trim_start(),
            None => break,
        }
    }
    current.trim().to_owned()
}

/// Extracts `<...>` Message-ID tokens from an `In-Reply-To` or `References` header.
#[must_use]
pub fn extract_message_ids(header_value: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = header_value;
    while let Some(start) = rest.find('<') {
        let after_start = &rest[start..];
        let Some(end) = after_start.find('>') else {
            break;
        };
        let token = &after_start[..=end];
        if token.len() > 2 && !token.contains(char::is_whitespace) {
            ids.push(token.to_owned());
        }
        rest = &after_start[end + 1..];
    }
    ids
}

/// Builds the outbound `References` header by appending `parent_message_id` to `parent_references`
/// without duplicates.
#[must_use]
pub fn build_references(
    parent_references: Option<&str>,
    parent_message_id: Option<&str>,
) -> Option<String> {
    let mut ids = parent_references
        .map(extract_message_ids)
        .unwrap_or_default();
    if let Some(pid) = parent_message_id {
        for token in extract_message_ids(pid) {
            if !ids.contains(&token) {
                ids.push(token);
            }
        }
    }
    if ids.is_empty() {
        None
    } else {
        Some(ids.join(" "))
    }
}

/// Generates a unique RFC 5322 `Message-ID` scoped to `domain`.
pub fn generate_rfc_message_id(domain: &str) -> Result<String> {
    let tok = generate_opaque_token("msg")?;
    let clean_domain = domain.trim().trim_matches('@');
    let host = if clean_domain.is_empty() {
        "localhost"
    } else {
        clean_domain
    };
    Ok(format!("<{tok}@{host}>"))
}

/// Resolves the `thread_id` for a message inside `mailbox_id` using `In-Reply-To` and `References`.
///
/// Checks `in_reply_to` first, then walks `references` from newest to oldest. If no existing
/// message in `mailbox_id` matches, generates a fresh `thr_*` identifier.
pub async fn resolve_thread_id(
    db: &dyn Database,
    mailbox_id: &str,
    in_reply_to: Option<&str>,
    references: Option<&str>,
) -> Result<String> {
    let mut candidates = Vec::new();
    if let Some(irt) = in_reply_to {
        candidates.extend(extract_message_ids(irt));
    }
    if let Some(refs) = references {
        for id in extract_message_ids(refs).into_iter().rev() {
            if !candidates.contains(&id) {
                candidates.push(id);
            }
        }
    }

    for rfc_id in candidates {
        if let Some(row) = db
            .query_one(
                "SELECT thread_id FROM messages WHERE mailbox_id = ? AND rfc_message_id = ? LIMIT 1",
                &[SqlValue::from(mailbox_id), SqlValue::from(rfc_id.as_str())],
            )
            .await?
        {
            return row.text("thread_id");
        }
    }

    generate_opaque_token("thr")
}
