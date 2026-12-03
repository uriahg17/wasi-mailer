//! Retention cleanup for messages in Trash.

use std::collections::BTreeMap;

use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::Result;
use wasi_forge::storage::ObjectStore;

use crate::prefs::get_prefs;

/// Permanently deletes Trash messages whose configured retention has expired.
///
/// Shared mailboxes use the longest configured retention among their members;
/// a zero-day preference disables automatic deletion for that mailbox.
///
/// # Errors
///
/// Returns an error if preference loading, database operations, or object deletion fails.
pub async fn purge_expired_trash(
    db: &dyn Database,
    store: &dyn ObjectStore,
    now: i64,
) -> Result<u64> {
    let memberships = db
        .query(
            "SELECT mailbox_id, user_id FROM mailbox_members ORDER BY mailbox_id, user_id",
            &[],
        )
        .await?;
    let mut retention_by_mailbox = BTreeMap::<String, Vec<u32>>::new();
    for membership in memberships {
        let mailbox_id = membership.text("mailbox_id")?;
        let user_id = membership.text("user_id")?;
        let preferences = get_prefs(db, &user_id).await?;
        retention_by_mailbox
            .entry(mailbox_id)
            .or_default()
            .push(preferences.trash_retention_days);
    }

    let mut purged = 0_u64;
    for (mailbox_id, preferences) in retention_by_mailbox {
        if preferences.is_empty() || preferences.contains(&0) {
            continue;
        }
        let Some(retention_days) = preferences.into_iter().max() else {
            continue;
        };
        let retention_days = i64::from(retention_days);
        let cutoff = now.saturating_sub(retention_days.saturating_mul(86_400));
        let Some(trash_folder) = db
            .query_one(
                "SELECT id FROM folders WHERE mailbox_id = ? AND system_role = 'trash'",
                &[SqlValue::from(mailbox_id.as_str())],
            )
            .await?
        else {
            continue;
        };
        let folder_id = trash_folder.text("id")?;
        let expired = db
            .query(
                "SELECT id, raw_storage_key FROM messages
                 WHERE mailbox_id = ? AND folder_id = ? AND trashed_at IS NOT NULL AND trashed_at <= ?
                 ORDER BY trashed_at, id",
                &[
                    SqlValue::from(mailbox_id.as_str()),
                    SqlValue::from(folder_id.as_str()),
                    SqlValue::from(cutoff),
                ],
            )
            .await?;
        for message in expired {
            let message_id = message.text("id")?;
            let mut storage_keys = Vec::new();
            if let Some(raw_key) = message.opt_text("raw_storage_key")? {
                storage_keys.push(raw_key);
            }
            for attachment in db
                .query(
                    "SELECT storage_key FROM attachments WHERE message_id = ?",
                    &[SqlValue::from(message_id.as_str())],
                )
                .await?
            {
                storage_keys.push(attachment.text("storage_key")?);
            }
            let deleted = db
                .execute(
                    "DELETE FROM messages
                     WHERE id = ? AND mailbox_id = ? AND folder_id = ? AND trashed_at IS NOT NULL AND trashed_at <= ?",
                    &[
                        SqlValue::from(message_id.as_str()),
                        SqlValue::from(mailbox_id.as_str()),
                        SqlValue::from(folder_id.as_str()),
                        SqlValue::from(cutoff),
                    ],
                )
                .await?;
            if deleted == 0 {
                continue;
            }
            for storage_key in storage_keys {
                store.delete(&storage_key).await?;
            }
            purged = purged.saturating_add(1);
        }
    }
    Ok(purged)
}
