//! Shared scheduled work for native Tokio and Cloudflare Workers cron events.

use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};

#[cfg(target_arch = "wasm32")]
use bytes::Bytes;

use crate::routes::AppState;

/// Counters returned by one scheduled invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduledRunReport {
    /// Snoozed messages made visible again.
    pub snoozes_awakened: u64,
    /// Due outbound jobs processed.
    pub outbound_jobs: usize,
    /// Due webhook retries processed.
    pub webhook_retries: usize,
    /// Import job chunks processed.
    pub import_chunks: usize,
    /// Due unanswered sends surfaced in Inbox.
    pub follow_ups_triggered: u64,
    /// Calendar reminders dispatched to in-app realtime subscribers.
    pub calendar_reminders_dispatched: u64,
    /// Daily backups created, if enabled.
    pub backups_created: usize,
    /// Expired Trash and spam messages purged.
    pub messages_purged: u64,
    /// Expired inbound raw email objects removed.
    pub raw_eml_removed: u64,
    /// Expired sessions and passkey challenges removed.
    pub expired_auth_records_removed: u64,
}

/// Runs the scheduled work for one configured cron expression.
///
/// # Errors
///
/// Returns an error if a database, storage, provider or job operation fails.
pub async fn run_scheduled(state: &AppState, now: i64, cron: &str) -> Result<ScheduledRunReport> {
    let mut report = ScheduledRunReport::default();
    match cron {
        "*/5 * * * *" => {
            report.calendar_reminders_dispatched =
                dispatch_due_calendar_reminders(state, now).await?;
            report.follow_ups_triggered = state
                .db
                .execute(
                    "UPDATE follow_ups SET status = 'triggered', triggered_at = ?
                 WHERE status = 'pending' AND due_at <= ?
                   AND NOT EXISTS (
                     SELECT 1 FROM messages reply
                     WHERE reply.mailbox_id = follow_ups.mailbox_id
                       AND reply.thread_id = follow_ups.thread_id
                       AND NOT EXISTS (
                         SELECT 1 FROM outbound_jobs sent
                         WHERE sent.message_id = reply.id
                       )
                   )",
                    &[SqlValue::from(now), SqlValue::from(now)],
                )
                .await?;
            state
                .db
                .execute(
                    "UPDATE messages SET folder_id = (
                   SELECT id FROM folders WHERE mailbox_id = messages.mailbox_id AND slug = 'inbox'
                 )
                 WHERE id IN (SELECT message_id FROM follow_ups WHERE status = 'triggered')",
                    &[],
                )
                .await?;
            report.snoozes_awakened = state
                .db
                .execute(
                    "UPDATE messages SET snoozed_until = NULL
                     WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?",
                    &[SqlValue::from(now)],
                )
                .await?;
            report.outbound_jobs = crate::outbound::process_due_outbound_jobs(
                state.db.as_ref(),
                state.store.as_ref(),
                state.transport_resolver.as_ref(),
                now,
                100,
            )
            .await?;
            #[cfg(all(target_arch = "wasm32", feature = "workers"))]
            {
                report.webhook_retries =
                    crate::webhooks::enqueue_retries(state.db.as_ref(), state.queue.as_ref(), now)
                        .await?;
            }
            #[cfg(not(all(target_arch = "wasm32", feature = "workers")))]
            {
                report.webhook_retries = crate::webhooks::retry_due(
                    state.db.as_ref(),
                    state.provider_http.as_ref(),
                    &state.secret_key,
                    now,
                )
                .await?;
            }
            let imports = state
                .db
                .query(
                    "SELECT id FROM import_jobs WHERE status IN ('queued', 'processing')
                     ORDER BY updated_at ASC LIMIT 25",
                    &[],
                )
                .await?;
            for job in imports {
                let id = job.text("id")?;
                let chunk = crate::import::process_import_job_chunk(
                    state.db.as_ref(),
                    state.store.as_ref(),
                    &id,
                    200,
                )
                .await?;
                report.import_chunks += 1;
                #[cfg(target_arch = "wasm32")]
                if chunk.status == "processing" {
                    let payload = serde_json::json!({"kind":"import","job_id":id});
                    state
                        .queue
                        .enqueue(
                            "outbound",
                            Bytes::from(serde_json::to_vec(&payload).map_err(|error| {
                                ForgeError::Internal(format!("serialize import retry: {error}"))
                            })?),
                            None,
                        )
                        .await?;
                }
                #[cfg(not(target_arch = "wasm32"))]
                let _ = chunk;
            }
        }
        "0 3 * * *" => {
            if crate::backup::run_scheduled_backup(state.db.as_ref(), state.store.as_ref(), now)
                .await?
                .is_some()
            {
                report.backups_created = 1;
            }
            report.messages_purged =
                crate::trash::purge_expired_trash(state.db.as_ref(), state.store.as_ref(), now)
                    .await?;
            report.messages_purged = report.messages_purged.saturating_add(
                purge_expired_spam(state.db.as_ref(), state.store.as_ref(), now).await?,
            );
            report.raw_eml_removed =
                remove_expired_raw_eml(state.db.as_ref(), state.store.as_ref(), now).await?;
            report.expired_auth_records_removed = state
                .db
                .execute(
                    "DELETE FROM sessions WHERE expires_at <= ?",
                    &[SqlValue::from(now)],
                )
                .await?;
            report.expired_auth_records_removed =
                report.expired_auth_records_removed.saturating_add(
                    state
                        .db
                        .execute(
                            "DELETE FROM webauthn_challenges WHERE expires_at <= ?",
                            &[SqlValue::from(now)],
                        )
                        .await?,
                );
        }
        _ => {
            return Err(ForgeError::BadRequest(
                "unsupported scheduled cron expression".to_owned(),
            ));
        }
    }
    Ok(report)
}

async fn dispatch_due_calendar_reminders(state: &AppState, now: i64) -> Result<u64> {
    let due = state
        .db
        .query(
            "SELECT id, user_id, title, starts_at, reminder_minutes
             FROM calendar_events
             WHERE reminder_minutes IN (5, 10, 30, 60)
               AND reminder_sent_at IS NULL
               AND starts_at > ?
               AND starts_at - reminder_minutes * 60 <= ?
             ORDER BY starts_at, id",
            &[SqlValue::from(now), SqlValue::from(now)],
        )
        .await?;
    let mut dispatched = 0_u64;
    for event in due {
        let id = event.text("id")?;
        let user_id = event.text("user_id")?;
        let mailboxes = state
            .db
            .query(
                "SELECT mailbox_id FROM mailbox_members WHERE user_id = ? ORDER BY mailbox_id LIMIT 1",
                &[SqlValue::from(user_id.as_str())],
            )
            .await?;
        let Some(mailbox) = mailboxes.first() else {
            continue;
        };
        let mailbox_id = mailbox.text("mailbox_id")?;
        let starts_at = event.i64("starts_at")?;
        let reminder_minutes = event.i64("reminder_minutes")?;
        let claimed = state
            .db
            .execute(
                "UPDATE calendar_events SET reminder_sent_at = ?
                 WHERE id = ? AND reminder_minutes = ? AND starts_at = ? AND reminder_sent_at IS NULL",
                &[
                    SqlValue::from(now),
                    SqlValue::from(id.as_str()),
                    SqlValue::from(reminder_minutes),
                    SqlValue::from(starts_at),
                ],
            )
            .await?;
        if claimed == 0 {
            continue;
        }
        let notification = wasi_forge::realtime::RealtimeEvent {
            topic: format!("mailbox:{mailbox_id}"),
            event_type: "calendar.reminder".to_owned(),
            payload: serde_json::json!({
                "id": id.clone(),
                "title": event.text("title")?,
                "starts_at": starts_at,
                "reminder_minutes": reminder_minutes,
            }),
            timestamp: now,
        };
        if let Err(error) = state.events.publish(notification).await {
            state
                .db
                .execute(
                    "UPDATE calendar_events SET reminder_sent_at = NULL
                     WHERE id = ? AND reminder_sent_at = ?",
                    &[SqlValue::from(id.as_str()), SqlValue::from(now)],
                )
                .await?;
            return Err(error);
        }
        let push_payload = serde_json::json!({
            "title": "Calendar reminder",
            "body": format!("{} starts in {} minutes", event.text("title")?, reminder_minutes),
            "url": "/calendar",
            "tag": format!("calendar-reminder-{id}"),
        });
        if let Err(error) = crate::push::send_to_user_with_subject(
            state.db.as_ref(),
            state.provider_http.as_ref(),
            &state.secret_key,
            &user_id,
            &push_payload,
            now,
            state.vapid_subject.as_deref(),
        )
        .await
        {
            tracing::warn!(%error, user_id, "calendar reminder push failed");
        }
        dispatched = dispatched.saturating_add(1);
    }
    Ok(dispatched)
}

async fn purge_expired_spam(
    db: &dyn Database,
    store: &dyn wasi_forge::storage::ObjectStore,
    now: i64,
) -> Result<u64> {
    let cutoff = now.saturating_sub(30 * 86_400);
    let expired = db
        .query(
            "SELECT m.id, m.raw_storage_key FROM messages m
             JOIN folders f ON f.id = m.folder_id
             WHERE f.system_role = 'spam' AND m.received_at <= ?
             ORDER BY m.received_at, m.id",
            &[SqlValue::from(cutoff)],
        )
        .await?;
    let mut purged = 0_u64;
    for message in expired {
        let id = message.text("id")?;
        let mut keys = Vec::new();
        if let Some(key) = message.opt_text("raw_storage_key")? {
            keys.push(key);
        }
        for attachment in db
            .query(
                "SELECT storage_key FROM attachments WHERE message_id = ?",
                &[SqlValue::from(id.as_str())],
            )
            .await?
        {
            keys.push(attachment.text("storage_key")?);
        }
        let deleted = db
            .execute(
                "DELETE FROM messages WHERE id = ? AND received_at <= ?",
                &[SqlValue::from(id.as_str()), SqlValue::from(cutoff)],
            )
            .await?;
        if deleted == 0 {
            continue;
        }
        for key in keys {
            store.delete(&key).await?;
        }
        purged = purged.saturating_add(1);
    }
    Ok(purged)
}

async fn remove_expired_raw_eml(
    db: &dyn Database,
    store: &dyn wasi_forge::storage::ObjectStore,
    now: i64,
) -> Result<u64> {
    let cutoff = now.saturating_sub(30 * 86_400);
    let linked = db
        .query(
            "SELECT id, raw_storage_key FROM messages
             WHERE raw_storage_key LIKE 'inbound/%' AND received_at <= ?",
            &[SqlValue::from(cutoff)],
        )
        .await?;
    let mut removed = 0_u64;
    for message in linked {
        let message_id = message.text("id")?;
        let key = message.text("raw_storage_key")?;
        store.delete(&key).await?;
        db.execute(
            "UPDATE messages SET raw_storage_key = NULL WHERE id = ?",
            &[SqlValue::from(message_id.as_str())],
        )
        .await?;
        db.execute(
            "DELETE FROM inbound_events WHERE raw_storage_key = ?",
            &[SqlValue::from(key.as_str())],
        )
        .await?;
        removed = removed.saturating_add(1);
    }
    let expired = db
        .query(
            "SELECT e.idempotency_key, e.raw_storage_key FROM inbound_events e
             WHERE e.created_at <= ? AND e.status IN ('processed', 'rejected', 'forward_intent', 'dead_letter')",
            &[SqlValue::from(cutoff)],
        )
        .await?;
    for event in expired {
        let key = event.text("raw_storage_key")?;
        store.delete(&key).await?;
        db.execute(
            "DELETE FROM inbound_events WHERE idempotency_key = ?",
            &[SqlValue::from(event.text("idempotency_key")?)],
        )
        .await?;
        removed = removed.saturating_add(1);
    }
    Ok(removed)
}
