//! User-scoped Drive file vault backed by [`gol::storage::ObjectStore`].

use bytes::Bytes;
use gol::auth::password::generate_opaque_token;
use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result};
use gol::storage::ObjectStore;
use serde::{Deserialize, Serialize};

/// Maximum single Drive file upload size (10 MiB).
pub const MAX_DRIVE_FILE_BYTES: usize = 10 * 1024 * 1024;

/// Metadata record for a stored Drive file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveFile {
    /// File ID.
    pub id: String,
    /// Original filename.
    pub filename: String,
    /// MIME content type.
    pub content_type: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Creation timestamp (Unix seconds).
    pub created_at: i64,
}

/// Uploads a file owned by `user_id` into `store` and persists its metadata.
pub async fn upload_drive_file(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    filename: &str,
    content_type: &str,
    body: Bytes,
    now_unix: i64,
) -> Result<DriveFile> {
    if body.len() > MAX_DRIVE_FILE_BYTES {
        return Err(GolError::PayloadTooLarge {
            max_bytes: MAX_DRIVE_FILE_BYTES,
        });
    }
    let clean_name = filename
        .trim()
        .replace(['/', '\\', '\0'], "_")
        .chars()
        .take(180)
        .collect::<String>();
    let safe_name = if clean_name.is_empty() {
        "untitled.bin".to_owned()
    } else {
        clean_name
    };
    let ct = if content_type.trim().is_empty() {
        "application/octet-stream"
    } else {
        content_type.trim()
    };

    let id = generate_opaque_token("drv")?;
    let storage_key = format!("drive/{user_id}/{id}");
    let size_bytes = body.len() as u64;

    store.put(&storage_key, body, Some(ct)).await?;

    db.execute(
        "INSERT INTO drive_files (id, user_id, filename, content_type, size_bytes, storage_key, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(safe_name.as_str()),
            SqlValue::from(ct),
            SqlValue::from(i64::try_from(size_bytes).unwrap_or(0)),
            SqlValue::from(storage_key.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(DriveFile {
        id,
        filename: safe_name,
        content_type: ct.to_owned(),
        size_bytes,
        created_at: now_unix,
    })
}

/// Lists Drive files owned by `user_id`.
pub async fn list_drive_files(db: &dyn Database, user_id: &str) -> Result<Vec<DriveFile>> {
    let rows = db
        .query(
            "SELECT id, filename, content_type, size_bytes, created_at
             FROM drive_files
             WHERE user_id = ?
             ORDER BY created_at DESC, id DESC",
            &[SqlValue::from(user_id)],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(DriveFile {
            id: r.text("id")?,
            filename: r.text("filename")?,
            content_type: r.text("content_type")?,
            size_bytes: u64::try_from(r.i64("size_bytes")?.max(0)).unwrap_or(0),
            created_at: r.i64("created_at")?,
        });
    }
    Ok(out)
}

/// Downloads a Drive file owned by `user_id`.
pub async fn download_drive_file(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    file_id: &str,
) -> Result<Option<(DriveFile, Bytes)>> {
    let Some(r) = db
        .query_one(
            "SELECT id, filename, content_type, size_bytes, storage_key, created_at
             FROM drive_files
             WHERE id = ? AND user_id = ?",
            &[SqlValue::from(file_id), SqlValue::from(user_id)],
        )
        .await?
    else {
        return Ok(None);
    };
    let storage_key = r.text("storage_key")?;
    let Some(obj) = store.get(&storage_key).await? else {
        return Ok(None);
    };
    let meta = DriveFile {
        id: r.text("id")?,
        filename: r.text("filename")?,
        content_type: r.text("content_type")?,
        size_bytes: u64::try_from(r.i64("size_bytes")?.max(0)).unwrap_or(0),
        created_at: r.i64("created_at")?,
    };
    Ok(Some((meta, obj.bytes)))
}

/// Deletes a Drive file owned by `user_id` from both metadata and object storage.
pub async fn delete_drive_file(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    file_id: &str,
) -> Result<bool> {
    let Some(r) = db
        .query_one(
            "SELECT storage_key FROM drive_files WHERE id = ? AND user_id = ?",
            &[SqlValue::from(file_id), SqlValue::from(user_id)],
        )
        .await?
    else {
        return Ok(false);
    };
    let storage_key = r.text("storage_key")?;
    let deleted = db
        .execute(
            "DELETE FROM drive_files WHERE id = ? AND user_id = ?",
            &[SqlValue::from(file_id), SqlValue::from(user_id)],
        )
        .await?;
    if deleted > 0 {
        let _ = store.delete(&storage_key).await;
        Ok(true)
    } else {
        Ok(false)
    }
}
