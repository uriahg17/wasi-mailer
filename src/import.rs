//! Durable chunked imports for MBOX, Takeout MBOX, and individual EML messages.

use bytes::Bytes;
use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result};
use gol::queue::QueueOutcome;
use gol::storage::ObjectStore;

use crate::backup::split_mbox;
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
            "SELECT mailbox_id, source, status, cursor, total, imported, skipped, failed FROM import_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await?
    else {
        return Err(GolError::NotFound("import job not found".to_owned()));
    };
    let mailbox_id = job.text("mailbox_id")?;
    let source = job.text("source")?;
    let mut status = job.text("status")?;
    let mut cursor = job.i64("cursor")?.max(0) as usize;
    let total = job.i64("total")?.max(0) as usize;
    let mut imported = job.i64("imported")?.max(0) as u64;
    let mut skipped = job.i64("skipped")?.max(0) as u64;
    let failed = job.i64("failed")?.max(0) as u64;
    if status == "cancelled" || status == "completed" {
        return Ok(report(status, cursor, total, imported, skipped, failed));
    }
    let source_key = format!("import-jobs/{job_id}/source");
    let Some(source_object) = store.get(&source_key).await? else {
        return Err(GolError::NotFound(
            "import source file not found".to_owned(),
        ));
    };
    let source_text = String::from_utf8_lossy(&source_object.bytes);
    let messages = match source.as_str() {
        "eml" => vec![source_text.into_owned()],
        "mbox" | "takeout" => split_mbox(&source_text),
        _ => return Err(GolError::BadRequest("unsupported import source".to_owned())),
    };
    if cursor >= messages.len() {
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
        .ok_or_else(|| GolError::NotFound("mailbox not found".to_owned()))?;
    let envelope_to = mailbox.text("address")?;
    let limit = chunk.clamp(1, 200);
    let end = cursor.saturating_add(limit).min(messages.len());
    while cursor < end {
        let raw = messages[cursor].as_bytes();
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
                return Err(GolError::BadRequest(format!(
                    "import message failed: {reason}"
                )));
            }
        }
        cursor += 1;
    }
    status = if cursor >= messages.len() {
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
        "UPDATE import_jobs SET cursor = ?, progress = ?, imported = ?, skipped = ?, status = ?, updated_at = ?
         WHERE id = ? AND status != 'cancelled'",
        &[
            SqlValue::from(cursor as i64),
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
