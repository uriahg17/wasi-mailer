//! Durable chunked imports for MBOX, Takeout MBOX, and individual EML messages.

use bytes::Bytes;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::queue::QueueOutcome;
use wasi_forge::storage::ObjectStore;

use crate::inbound::{InboundJob, process_inbound_job};

/// Result of processing one bounded import chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportChunkReport {
    /// Current persisted job status.
    pub status: String,
    /// Percentage complete from 0 through 100.
    pub progress: u64,
    /// Number of messages imported by this job.
    pub imported: u64,
    /// Number of duplicate messages skipped by this job.
    pub skipped: u64,
    /// Number of messages that failed processing.
    pub failed: u64,
}

/// Processes at most `chunk` messages, persisting a cursor for safe resume.
///
/// # Errors
///
/// Returns an error for missing job data, storage failures, database failures, or invalid messages.
pub async fn process_import_job_chunk(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job_id: &str,
    chunk: usize,
) -> Result<ImportChunkReport> {
    let Some(job) = db
        .query_one(
            "SELECT mailbox_id, source, status, cursor, cursor_bytes, total, imported, skipped, failed FROM import_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("import job not found".to_owned()));
    };
    let mailbox_id = job.text("mailbox_id")?;
    let source = job.text("source")?;
    let mut status = job.text("status")?;
    let mut cursor = job.i64("cursor")?.max(0) as usize;
    let mut cursor_bytes = job.i64("cursor_bytes")?.max(0) as u64;
    let total = job.i64("total")?.max(0) as usize;
    let mut imported = job.i64("imported")?.max(0) as u64;
    let mut skipped = job.i64("skipped")?.max(0) as u64;
    let failed = job.i64("failed")?.max(0) as u64;
    if status == "cancelled" || status == "completed" {
        return Ok(report(status, cursor, total, imported, skipped, failed));
    }
    if cursor >= total {
        status = "completed".to_owned();
        db.execute(
            "UPDATE import_jobs SET status = 'completed', progress = 100, updated_at = ? WHERE id = ? AND status != 'cancelled'",
            &[SqlValue::from(unix_time()), SqlValue::from(job_id)],
        )
        .await?;
        return Ok(report(status, total, total, imported, skipped, failed));
    }
    let mailbox = db
        .query_one(
            "SELECT address FROM mailboxes WHERE id = ?",
            &[SqlValue::from(mailbox_id.as_str())],
        )
        .await?
        .ok_or_else(|| ForgeError::NotFound("mailbox not found".to_owned()))?;
    let envelope_to = mailbox.text("address")?;
    let limit = chunk.clamp(1, 200);
    let source_key = format!("import-jobs/{job_id}/source");
    let (messages, next_offset, at_end) = match source.as_str() {
        "mbox" | "takeout" => read_mbox_chunk(store, &source_key, cursor_bytes, limit).await?,
        "eml" => {
            let object = store
                .get(&source_key)
                .await?
                .ok_or_else(|| ForgeError::NotFound("import source file not found".to_owned()))?;
            (vec![object.bytes], 0, true)
        }
        "imap" => {
            let mut messages = Vec::new();
            for index in cursor..cursor.saturating_add(limit).min(total) {
                let key = format!("import-jobs/{job_id}/message-{index}.eml");
                let object = store.get(&key).await?.ok_or_else(|| {
                    ForgeError::NotFound("staged IMAP message not found".to_owned())
                })?;
                messages.push(object.bytes);
            }
            (messages, 0, cursor.saturating_add(limit) >= total)
        }
        _ => {
            return Err(ForgeError::BadRequest(
                "unsupported import source".to_owned(),
            ));
        }
    };
    for raw in messages {
        let raw = raw.as_ref();
        if let Some(message_id) = header(raw, "Message-ID")
            && db
                .query_one(
                    "SELECT id FROM messages WHERE mailbox_id = ? AND rfc_message_id = ?",
                    &[
                        SqlValue::from(mailbox_id.as_str()),
                        SqlValue::from(message_id.as_str()),
                    ],
                )
                .await?
                .is_some()
        {
            skipped = skipped.saturating_add(1);
            cursor += 1;
            continue;
        }
        let raw_storage_key = format!("imports/{job_id}/message-{cursor}.eml");
        store
            .put(
                &raw_storage_key,
                Bytes::copy_from_slice(raw),
                Some("message/rfc822"),
            )
            .await?;
        let inbound = InboundJob {
            idempotency_key: format!("import:{job_id}:{cursor}"),
            envelope_from: header(raw, "From").unwrap_or_else(|| "import@localhost".to_owned()),
            envelope_to: envelope_to.clone(),
            raw_storage_key,
            received_at: unix_time(),
        };
        match process_inbound_job(db, store, &inbound).await? {
            QueueOutcome::Ack => imported = imported.saturating_add(1),
            QueueOutcome::Retry { reason, .. } | QueueOutcome::DeadLetter { reason } => {
                return Err(ForgeError::BadRequest(format!(
                    "import message failed: {reason}"
                )));
            }
        }
        cursor += 1;
    }
    cursor_bytes = next_offset;
    status = if cursor >= total || at_end {
        "completed".to_owned()
    } else {
        "processing".to_owned()
    };
    let progress = cursor
        .saturating_mul(100)
        .checked_div(total)
        .unwrap_or(100)
        .min(100) as u64;
    db.execute(
        "UPDATE import_jobs SET cursor = ?, cursor_bytes = ?, progress = ?, imported = ?, skipped = ?, status = ?, updated_at = ?
         WHERE id = ? AND status != 'cancelled'",
        &[
            SqlValue::from(cursor as i64),
            SqlValue::from(cursor_bytes as i64),
            SqlValue::from(progress as i64),
            SqlValue::from(imported as i64),
            SqlValue::from(skipped as i64),
            SqlValue::from(status.as_str()),
            SqlValue::from(unix_time()),
            SqlValue::from(job_id),
        ],
    )
    .await?;
    Ok(ImportChunkReport {
        status,
        progress,
        imported,
        skipped,
        failed,
    })
}

async fn read_mbox_chunk(
    store: &dyn ObjectStore,
    key: &str,
    start: u64,
    limit: usize,
) -> Result<(Vec<Bytes>, u64, bool)> {
    let length = store
        .head(key)
        .await?
        .ok_or_else(|| ForgeError::NotFound("import source file not found".to_owned()))?
        .size;
    let mut messages = Vec::new();
    let mut current = Vec::new();
    let mut line = Vec::new();
    let mut offset = start;
    while offset < length {
        let end = offset.saturating_add(64 * 1024).min(length);
        let range = store
            .get_range(key, offset..end)
            .await?
            .ok_or_else(|| ForgeError::NotFound("import source file not found".to_owned()))?;
        if range.bytes.is_empty() {
            return Err(ForgeError::Internal(
                "import range returned no bytes".to_owned(),
            ));
        }
        for byte in range.bytes.iter().copied() {
            line.push(byte);
            offset += 1;
            if byte == b'\n' {
                let line_start = offset.saturating_sub(line.len() as u64);
                if push_mbox_line(&line, &mut current, &mut messages, limit) {
                    return Ok((messages, line_start, false));
                }
                line.clear();
            }
        }
    }
    if !line.is_empty() {
        let line_start = offset.saturating_sub(line.len() as u64);
        if push_mbox_line(&line, &mut current, &mut messages, limit) {
            return Ok((messages, line_start, false));
        }
    }
    if current.iter().any(|byte| !byte.is_ascii_whitespace()) {
        messages.push(Bytes::from(current));
    }
    Ok((messages, length, true))
}

fn push_mbox_line(
    line: &[u8],
    current: &mut Vec<u8>,
    messages: &mut Vec<Bytes>,
    limit: usize,
) -> bool {
    if line.starts_with(b"From ") {
        if current.iter().any(|byte| !byte.is_ascii_whitespace()) {
            messages.push(Bytes::from(std::mem::take(current)));
            if messages.len() >= limit {
                return true;
            }
        }
        current.clear();
        return false;
    }
    let normalized = line.strip_suffix(b"\n").unwrap_or(line);
    let normalized = normalized.strip_suffix(b"\r").unwrap_or(normalized);
    current.extend_from_slice(normalized);
    current.extend_from_slice(b"\r\n");
    false
}

fn report(
    status: String,
    cursor: usize,
    total: usize,
    imported: u64,
    skipped: u64,
    failed: u64,
) -> ImportChunkReport {
    let progress = cursor
        .saturating_mul(100)
        .checked_div(total)
        .unwrap_or(0)
        .min(100) as u64;
    ImportChunkReport {
        status,
        progress,
        imported,
        skipped,
        failed,
    }
}

fn header(raw: &[u8], target: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let mut found: Option<String> = None;
    let mut matches_header = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if matches_header && let Some(value) = found.as_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            matches_header = name.trim().eq_ignore_ascii_case(target);
            if matches_header {
                found = Some(value.trim().to_owned());
            }
        }
    }
    found
}

fn unix_time() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        1_764_670_500
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasi_forge::storage::MemoryObjectStore;

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "fixture errors need contextual diagnostics"
    )]
    async fn resumes_mbox_after_large_message_without_scanning_previous_bytes() {
        let store = MemoryObjectStore::new();
        let body = "x".repeat(70 * 1024);
        let mbox = format!(
            "From first@test Thu Jan  1 00:00:00 2025\r\nFrom: first@test\r\nSubject: First\r\n\r\n{body}\r\n\
             From second@test Thu Jan  1 00:00:01 2025\r\nFrom: second@test\r\nSubject: Second\r\n\r\nSecond body\r\n"
        );
        store
            .put("source", Bytes::from(mbox), Some("application/mbox"))
            .await
            .expect("store source");
        let (first, offset, done) = read_mbox_chunk(&store, "source", 0, 1)
            .await
            .expect("read first chunk");
        assert_eq!(first.len(), 1);
        assert!(first[0].len() > 64 * 1024);
        assert!(offset > 64 * 1024);
        assert!(!done);
        let (second, _, done) = read_mbox_chunk(&store, "source", offset, 1)
            .await
            .expect("resume at delimiter");
        assert_eq!(second.len(), 1);
        assert!(String::from_utf8_lossy(&second[0]).contains("Subject: Second"));
        assert!(done);
    }
}
