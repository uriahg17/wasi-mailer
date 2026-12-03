//! User-scoped Drive file vault backed by [`wasi_forge::storage::ObjectStore`].

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::{
    generate_opaque_token, hash_password, hash_token_sha256, verify_password,
};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::storage::ObjectStore;

/// Maximum Drive file size.
pub const MAX_DRIVE_FILE_BYTES: usize = 512 * 1024 * 1024;
/// Resumable upload part size.
pub const DRIVE_UPLOAD_PART_BYTES: usize = 2 * 1024 * 1024;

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
    /// Whether the current user owns this file.
    #[serde(default)]
    pub can_manage: bool,
}

/// A user-owned Drive folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveFolder {
    /// Folder ID.
    pub id: String,
    /// Parent folder ID, or `None` for the Drive root.
    pub parent_id: Option<String>,
    /// Display name.
    pub name: String,
}

/// Lists immediate child folders in a user's Drive.
pub async fn list_drive_folders(
    db: &dyn Database,
    user_id: &str,
    parent_id: Option<&str>,
) -> Result<Vec<DriveFolder>> {
    let rows = if let Some(parent_id) = parent_id {
        if db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
        {
            return Err(ForgeError::NotFound("drive folder not found".to_owned()));
        }
        db.query("SELECT id, parent_id, name FROM drive_folders WHERE user_id = ? AND parent_id = ? ORDER BY name", &[SqlValue::from(user_id), SqlValue::from(parent_id)]).await?
    } else {
        db.query("SELECT id, parent_id, name FROM drive_folders WHERE user_id = ? AND parent_id IS NULL ORDER BY name", &[SqlValue::from(user_id)]).await?
    };
    rows.into_iter()
        .map(|row| {
            Ok(DriveFolder {
                id: row.text("id")?,
                parent_id: row.opt_text("parent_id")?,
                name: row.text("name")?,
            })
        })
        .collect()
}

/// Lists every folder owned by a user for destination pickers.
pub async fn list_all_drive_folders(db: &dyn Database, user_id: &str) -> Result<Vec<DriveFolder>> {
    db.query(
        "SELECT id, parent_id, name FROM drive_folders WHERE user_id = ? ORDER BY name, id",
        &[SqlValue::from(user_id)],
    )
    .await?
    .into_iter()
    .map(|row| {
        Ok(DriveFolder {
            id: row.text("id")?,
            parent_id: row.opt_text("parent_id")?,
            name: row.text("name")?,
        })
    })
    .collect()
}

/// Loads a root-to-leaf folder path for breadcrumb rendering.
pub async fn drive_breadcrumbs(
    db: &dyn Database,
    user_id: &str,
    folder_id: &str,
) -> Result<Vec<DriveFolder>> {
    let mut path = Vec::new();
    let mut cursor = Some(folder_id.to_owned());
    for _ in 0..64 {
        let Some(id) = cursor else { break };
        let Some(row) = db
            .query_one(
                "SELECT id, parent_id, name FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(id.as_str()), SqlValue::from(user_id)],
            )
            .await?
        else {
            return Err(ForgeError::NotFound("drive folder not found".to_owned()));
        };
        cursor = row.opt_text("parent_id")?;
        path.push(DriveFolder {
            id: row.text("id")?,
            parent_id: cursor.clone(),
            name: row.text("name")?,
        });
    }
    path.reverse();
    Ok(path)
}

/// Creates a folder beneath another owned folder or at the root.
pub async fn create_drive_folder(
    db: &dyn Database,
    user_id: &str,
    parent_id: Option<&str>,
    name: &str,
    now: i64,
) -> Result<DriveFolder> {
    let name = name.trim();
    if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(ForgeError::BadRequest(
            "folder name must be between 1 and 255 characters".to_owned(),
        ));
    }
    if let Some(parent_id) = parent_id
        && db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
    {
        return Err(ForgeError::NotFound("parent folder not found".to_owned()));
    }
    let id = generate_opaque_token("df")?;
    db.execute("INSERT INTO drive_folders (id, user_id, parent_id, name, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)", &[
        SqlValue::from(id.as_str()), SqlValue::from(user_id), SqlValue::from(parent_id), SqlValue::from(name), SqlValue::from(now), SqlValue::from(now),
    ]).await?;
    Ok(DriveFolder {
        id,
        parent_id: parent_id.map(str::to_owned),
        name: name.to_owned(),
    })
}

/// Renames or moves an owned folder, rejecting cycles.
pub async fn update_drive_folder(
    db: &dyn Database,
    user_id: &str,
    id: &str,
    parent_id: Option<&str>,
    name: &str,
    now: i64,
) -> Result<bool> {
    let name = name.trim();
    if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(ForgeError::BadRequest(
            "folder name must be between 1 and 255 characters".to_owned(),
        ));
    }
    if db
        .query_one(
            "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
            &[SqlValue::from(id), SqlValue::from(user_id)],
        )
        .await?
        .is_none()
    {
        return Ok(false);
    }
    let mut cursor = parent_id.map(str::to_owned);
    for _ in 0..64 {
        let Some(parent) = cursor else { break };
        if parent == id {
            return Err(ForgeError::BadRequest(
                "a folder cannot be moved into itself or a descendant".to_owned(),
            ));
        }
        let Some(row) = db
            .query_one(
                "SELECT parent_id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent.as_str()), SqlValue::from(user_id)],
            )
            .await?
        else {
            return Err(ForgeError::NotFound("parent folder not found".to_owned()));
        };
        cursor = row.opt_text("parent_id")?;
    }
    db.execute("UPDATE drive_folders SET parent_id = ?, name = ?, updated_at = ? WHERE id = ? AND user_id = ?", &[
        SqlValue::from(parent_id), SqlValue::from(name), SqlValue::from(now), SqlValue::from(id), SqlValue::from(user_id),
    ]).await?;
    Ok(true)
}

/// Deletes an empty owned folder.
pub async fn delete_drive_folder(db: &dyn Database, user_id: &str, id: &str) -> Result<bool> {
    if db
        .query_one(
            "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
            &[SqlValue::from(id), SqlValue::from(user_id)],
        )
        .await?
        .is_none()
    {
        return Ok(false);
    }
    let has_children = db
        .query_one(
            "SELECT id FROM drive_folders WHERE parent_id = ? LIMIT 1",
            &[SqlValue::from(id)],
        )
        .await?
        .is_some();
    let has_files = db
        .query_one(
            "SELECT id FROM drive_files WHERE parent_id = ? LIMIT 1",
            &[SqlValue::from(id)],
        )
        .await?
        .is_some();
    if has_children || has_files {
        return Err(ForgeError::Conflict(
            "move or delete the folder contents first".to_owned(),
        ));
    }
    Ok(db
        .execute(
            "DELETE FROM drive_folders WHERE id = ? AND user_id = ?",
            &[SqlValue::from(id), SqlValue::from(user_id)],
        )
        .await?
        > 0)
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
    upload_drive_file_in_folder(
        db,
        store,
        user_id,
        None,
        filename,
        content_type,
        body,
        now_unix,
    )
    .await
}

/// Uploads a file into an owned folder or the Drive root.
#[expect(
    clippy::too_many_arguments,
    reason = "the function keeps storage and upload metadata at the service boundary"
)]
pub async fn upload_drive_file_in_folder(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    parent_id: Option<&str>,
    filename: &str,
    content_type: &str,
    body: Bytes,
    now_unix: i64,
) -> Result<DriveFile> {
    if body.len() > MAX_DRIVE_FILE_BYTES {
        return Err(ForgeError::PayloadTooLarge {
            max_bytes: MAX_DRIVE_FILE_BYTES,
        });
    }
    if let Some(parent_id) = parent_id
        && db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
    {
        return Err(ForgeError::NotFound(
            "destination folder not found".to_owned(),
        ));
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
        "INSERT INTO drive_files (id, user_id, filename, content_type, size_bytes, storage_key, created_at, parent_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(safe_name.as_str()),
            SqlValue::from(ct),
            SqlValue::from(i64::try_from(size_bytes).unwrap_or(0)),
            SqlValue::from(storage_key.as_str()),
            SqlValue::from(now_unix),
            SqlValue::from(parent_id),
        ],
    )
    .await?;

    Ok(DriveFile {
        id,
        filename: safe_name,
        content_type: ct.to_owned(),
        size_bytes,
        created_at: now_unix,
        can_manage: true,
    })
}

/// Lists Drive files owned by `user_id`.
pub async fn list_drive_files(db: &dyn Database, user_id: &str) -> Result<Vec<DriveFile>> {
    let rows = db
        .query(
            "SELECT id, user_id, filename, content_type, size_bytes, created_at
             FROM drive_files
             WHERE user_id = ? OR EXISTS (
                 SELECT 1 FROM drive_permissions p
                 WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ?
                   AND p.permission IN ('read', 'write')
             )
             ORDER BY created_at DESC, id DESC",
            &[SqlValue::from(user_id), SqlValue::from(user_id)],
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
            can_manage: r.text("user_id")? == user_id,
        });
    }
    Ok(out)
}

/// Lists files directly inside a folder, or at the Drive root.
pub async fn list_drive_files_in_folder(
    db: &dyn Database,
    user_id: &str,
    parent_id: Option<&str>,
) -> Result<Vec<DriveFile>> {
    let rows = if let Some(parent_id) = parent_id {
        if db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
        {
            return Err(ForgeError::NotFound("drive folder not found".to_owned()));
        }
        db.query("SELECT id, user_id, filename, content_type, size_bytes, created_at FROM drive_files WHERE user_id = ? AND parent_id = ? ORDER BY created_at DESC, id DESC", &[SqlValue::from(user_id), SqlValue::from(parent_id)]).await?
    } else {
        db.query("SELECT id, user_id, filename, content_type, size_bytes, created_at FROM drive_files WHERE (user_id = ? AND parent_id IS NULL) OR EXISTS (SELECT 1 FROM drive_permissions p WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ? AND p.permission IN ('read','write')) ORDER BY created_at DESC, id DESC", &[SqlValue::from(user_id), SqlValue::from(user_id)]).await?
    };
    rows.into_iter()
        .map(|row| {
            Ok(DriveFile {
                id: row.text("id")?,
                filename: row.text("filename")?,
                content_type: row.text("content_type")?,
                size_bytes: u64::try_from(row.i64("size_bytes")?.max(0)).unwrap_or(0),
                created_at: row.i64("created_at")?,
                can_manage: row.text("user_id")? == user_id,
            })
        })
        .collect()
}

/// Moves an owned file into an owned folder or to the Drive root.
pub async fn move_drive_file(
    db: &dyn Database,
    user_id: &str,
    file_id: &str,
    parent_id: Option<&str>,
) -> Result<bool> {
    if let Some(parent_id) = parent_id
        && db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
    {
        return Err(ForgeError::NotFound(
            "destination folder not found".to_owned(),
        ));
    }
    Ok(db
        .execute(
            "UPDATE drive_files SET parent_id = ? WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(parent_id),
                SqlValue::from(file_id),
                SqlValue::from(user_id),
            ],
        )
        .await?
        > 0)
}

/// Replaces a file body for its owner or a workspace user with write access.
pub async fn replace_drive_file(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    file_id: &str,
    body: Bytes,
    content_type: &str,
) -> Result<bool> {
    if body.len() > MAX_DRIVE_FILE_BYTES {
        return Err(ForgeError::BadRequest(
            "file exceeds the 512 MiB Drive limit".to_owned(),
        ));
    }
    if content_type.is_empty()
        || content_type.len() > 255
        || content_type
            .chars()
            .any(|character| matches!(character, '\r' | '\n'))
    {
        return Err(ForgeError::BadRequest("invalid content type".to_owned()));
    }
    let Some(row) = db.query_one(
        "SELECT user_id, storage_key FROM drive_files WHERE id = ? AND (user_id = ? OR EXISTS (SELECT 1 FROM drive_permissions p WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ? AND p.permission = 'write'))",
        &[SqlValue::from(file_id), SqlValue::from(user_id), SqlValue::from(user_id)],
    ).await? else { return Ok(false); };
    let owner_id = row.text("user_id")?;
    let old_key = row.text("storage_key")?;
    let new_key = format!(
        "drive/{owner_id}/{file_id}/{}",
        generate_opaque_token("rev")?
    );
    store
        .put(&new_key, body.clone(), Some(content_type))
        .await?;
    let updated = match db.execute(
        "UPDATE drive_files SET storage_key = ?, size_bytes = ?, content_type = ? WHERE id = ? AND (user_id = ? OR EXISTS (SELECT 1 FROM drive_permissions p WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ? AND p.permission = 'write'))",
        &[SqlValue::from(new_key.as_str()), SqlValue::from(i64::try_from(body.len()).unwrap_or(0)), SqlValue::from(content_type), SqlValue::from(file_id), SqlValue::from(user_id), SqlValue::from(user_id)],
    ).await {
        Ok(updated) => updated,
        Err(error) => {
            let _ = store.delete(&new_key).await;
            return Err(error);
        }
    };
    if updated == 0 {
        let _ = store.delete(&new_key).await;
        return Ok(false);
    }
    let _ = store.delete(&old_key).await;
    Ok(true)
}

/// Grants a workspace user read or write access to an owned file.
pub async fn grant_drive_file_access(
    db: &dyn Database,
    owner_user_id: &str,
    recipient_user_id: &str,
    file_id: &str,
    permission: &str,
    now: i64,
) -> Result<String> {
    if !matches!(permission, "read" | "write") {
        return Err(ForgeError::BadRequest(
            "permission must be read or write".to_owned(),
        ));
    }
    if db
        .query_one(
            "SELECT id FROM drive_files WHERE id = ? AND user_id = ?",
            &[SqlValue::from(file_id), SqlValue::from(owner_user_id)],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("drive file not found".to_owned()));
    }
    if db
        .query_one(
            "SELECT id FROM users WHERE id = ?",
            &[SqlValue::from(recipient_user_id)],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("workspace user not found".to_owned()));
    }
    let id = generate_opaque_token("dacl")?;
    db.execute(
        "INSERT INTO drive_permissions (id, owner_user_id, shared_with_user_id, file_id, permission, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        &[SqlValue::from(id.as_str()), SqlValue::from(owner_user_id), SqlValue::from(recipient_user_id), SqlValue::from(file_id), SqlValue::from(permission), SqlValue::from(now)],
    ).await?;
    Ok(id)
}

/// Builds an uncompressed ZIP containing files accessible to the requesting user.
pub async fn zip_drive_files(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    file_ids: &[String],
) -> Result<Bytes> {
    use std::collections::HashSet;
    use std::io::{Cursor, Write};
    use zip::write::{SimpleFileOptions, ZipWriter};

    if file_ids.is_empty() || file_ids.len() > 100 {
        return Err(ForgeError::BadRequest(
            "select between 1 and 100 files".to_owned(),
        ));
    }
    let mut seen_ids = HashSet::with_capacity(file_ids.len());
    let mut total_size = 0_u64;
    for file_id in file_ids {
        if !seen_ids.insert(file_id) {
            return Err(ForgeError::BadRequest(
                "a file can only be selected once".to_owned(),
            ));
        }
        let Some(row) = db.query_one(
            "SELECT size_bytes FROM drive_files WHERE id = ? AND (user_id = ? OR EXISTS (SELECT 1 FROM drive_permissions p WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ? AND p.permission IN ('read','write')))",
            &[SqlValue::from(file_id.as_str()), SqlValue::from(user_id), SqlValue::from(user_id)],
        ).await? else {
            return Err(ForgeError::NotFound("drive file not found".to_owned()));
        };
        total_size =
            total_size.saturating_add(u64::try_from(row.i64("size_bytes")?.max(0)).unwrap_or(0));
        if total_size > 512 * 1024 * 1024 {
            return Err(ForgeError::BadRequest(
                "ZIP download is limited to 512 MiB".to_owned(),
            ));
        }
    }
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let mut entry_names = HashSet::with_capacity(file_ids.len());
    for file_id in file_ids {
        let Some((file, bytes)) = download_drive_file(db, store, user_id, file_id).await? else {
            return Err(ForgeError::NotFound("drive file not found".to_owned()));
        };
        let mut entry_name = file.filename.clone();
        if !entry_names.insert(entry_name.clone()) {
            let suffix = file
                .id
                .chars()
                .rev()
                .take(8)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>();
            entry_name = format!("{suffix}-{}", file.filename);
        }
        writer
            .start_file(
                entry_name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(|error| ForgeError::Internal(format!("create ZIP entry: {error}")))?;
        writer
            .write_all(&bytes)
            .map_err(|error| ForgeError::Internal(format!("write ZIP entry: {error}")))?;
    }
    let archive = writer
        .finish()
        .map_err(|error| ForgeError::Internal(format!("finish ZIP archive: {error}")))?;
    Ok(Bytes::from(archive.into_inner()))
}

/// Multipart upload plan returned to the client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveUploadPlan {
    /// Upload ID.
    pub id: String,
    /// Required part size.
    pub part_size: usize,
    /// Number of parts.
    pub part_count: usize,
}

/// Public share metadata that is safe to use when rendering a share page.
#[derive(Debug, Clone)]
pub struct PublicDriveShare {
    /// Share row ID.
    pub id: String,
    /// Linked file metadata.
    pub file: DriveFile,
    /// Whether this link requires a password.
    pub password_protected: bool,
}

/// Creates an unguessable public share and stores only its token hash.
pub async fn create_public_drive_share(
    db: &dyn Database,
    user_id: &str,
    file_id: &str,
    expires_at: Option<i64>,
    password: Option<&str>,
    now: i64,
) -> Result<String> {
    if db
        .query_one(
            "SELECT id FROM drive_files WHERE id = ? AND user_id = ?",
            &[SqlValue::from(file_id), SqlValue::from(user_id)],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("drive file not found".to_owned()));
    }
    if expires_at.is_some_and(|expires| expires <= now) {
        return Err(ForgeError::BadRequest(
            "share expiry must be in the future".to_owned(),
        ));
    }
    if password.is_some_and(|value| !(8..=256).contains(&value.len())) {
        return Err(ForgeError::BadRequest(
            "share password must be between 8 and 256 characters".to_owned(),
        ));
    }
    let token = generate_opaque_token("shr")?;
    let token_hash = hash_token_sha256(&token);
    let password_hash = password.map(|value| hash_password(value, 10)).transpose()?;
    let id = generate_opaque_token("dps")?;
    db.execute(
        "INSERT INTO drive_public_shares (id, user_id, file_id, token_hash, expires_at, password_hash, download_count, created_at) VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
        &[SqlValue::from(id.as_str()), SqlValue::from(user_id), SqlValue::from(file_id), SqlValue::from(token_hash.as_str()), SqlValue::from(expires_at), SqlValue::from(password_hash.as_deref()), SqlValue::from(now)],
    ).await?;
    Ok(token)
}

/// Resolves a public link without exposing the stored password hash.
pub async fn find_public_drive_share(
    db: &dyn Database,
    token: &str,
    now: i64,
) -> Result<Option<PublicDriveShare>> {
    let token_hash = hash_token_sha256(token);
    let Some(row) = db.query_one(
        "SELECT s.id AS share_id, s.expires_at, s.password_hash, f.id, f.filename, f.content_type, f.size_bytes, f.created_at FROM drive_public_shares s JOIN drive_files f ON f.id = s.file_id WHERE s.token_hash = ?",
        &[SqlValue::from(token_hash.as_str())],
    ).await? else { return Ok(None); };
    if row
        .opt_i64("expires_at")?
        .is_some_and(|expires| expires <= now)
    {
        return Err(ForgeError::Conflict("share link expired".to_owned()));
    }
    Ok(Some(PublicDriveShare {
        id: row.text("share_id")?,
        file: DriveFile {
            id: row.text("id")?,
            filename: row.text("filename")?,
            content_type: row.text("content_type")?,
            size_bytes: u64::try_from(row.i64("size_bytes")?.max(0)).unwrap_or(0),
            created_at: row.i64("created_at")?,
            can_manage: false,
        },
        password_protected: row.opt_text("password_hash")?.is_some(),
    }))
}

/// Downloads a public shared file, checking expiry and optional password.
pub async fn download_public_drive_share(
    db: &dyn Database,
    store: &dyn ObjectStore,
    token: &str,
    now: i64,
    password: Option<&str>,
) -> Result<Option<(DriveFile, Bytes)>> {
    let token_hash = hash_token_sha256(token);
    let Some(row) = db.query_one(
        "SELECT s.id AS share_id, s.expires_at, s.password_hash, f.id, f.filename, f.content_type, f.size_bytes, f.storage_key, f.created_at FROM drive_public_shares s JOIN drive_files f ON f.id = s.file_id WHERE s.token_hash = ?",
        &[SqlValue::from(token_hash.as_str())],
    ).await? else { return Ok(None); };
    if row
        .opt_i64("expires_at")?
        .is_some_and(|expires| expires <= now)
    {
        return Err(ForgeError::Conflict("share link expired".to_owned()));
    }
    if let Some(hash) = row.opt_text("password_hash")?
        && !password.is_some_and(|password| verify_password(password, &hash).unwrap_or(false))
    {
        return Err(ForgeError::Unauthorized(
            "share password is incorrect".to_owned(),
        ));
    }
    let Some(object) = store.get(&row.text("storage_key")?).await? else {
        return Ok(None);
    };
    db.execute(
        "UPDATE drive_public_shares SET download_count = download_count + 1 WHERE id = ?",
        &[SqlValue::from(row.text("share_id")?)],
    )
    .await?;
    Ok(Some((
        DriveFile {
            id: row.text("id")?,
            filename: row.text("filename")?,
            content_type: row.text("content_type")?,
            size_bytes: u64::try_from(row.i64("size_bytes")?.max(0)).unwrap_or(0),
            created_at: row.i64("created_at")?,
            can_manage: false,
        },
        object.bytes,
    )))
}

/// Loads a safe preview for a public link without incrementing download count.
pub async fn preview_public_drive_share(
    db: &dyn Database,
    store: &dyn ObjectStore,
    token: &str,
    now: i64,
) -> Result<Option<(DriveFile, Bytes)>> {
    let token_hash = hash_token_sha256(token);
    let Some(row) = db.query_one(
        "SELECT s.expires_at, s.password_hash, f.id, f.filename, f.content_type, f.size_bytes, f.storage_key, f.created_at FROM drive_public_shares s JOIN drive_files f ON f.id = s.file_id WHERE s.token_hash = ?",
        &[SqlValue::from(token_hash.as_str())],
    ).await? else { return Ok(None); };
    if row
        .opt_i64("expires_at")?
        .is_some_and(|expires| expires <= now)
    {
        return Err(ForgeError::Conflict("share link expired".to_owned()));
    }
    if row.opt_text("password_hash")?.is_some() {
        return Err(ForgeError::Unauthorized(
            "share password is required".to_owned(),
        ));
    }
    let Some(object) = store.get(&row.text("storage_key")?).await? else {
        return Ok(None);
    };
    Ok(Some((
        DriveFile {
            id: row.text("id")?,
            filename: row.text("filename")?,
            content_type: row.text("content_type")?,
            size_bytes: u64::try_from(row.i64("size_bytes")?.max(0)).unwrap_or(0),
            created_at: row.i64("created_at")?,
            can_manage: false,
        },
        object.bytes,
    )))
}

/// Starts a resumable upload for a file larger than 8 MiB.
pub async fn start_drive_upload(
    db: &dyn Database,
    user_id: &str,
    parent_id: Option<&str>,
    filename: &str,
    content_type: &str,
    total_size: usize,
    now: i64,
) -> Result<DriveUploadPlan> {
    if total_size <= 8 * 1024 * 1024 || total_size > MAX_DRIVE_FILE_BYTES {
        return Err(ForgeError::BadRequest(
            "resumable uploads require files over 8 MiB and at most 512 MiB".to_owned(),
        ));
    }
    if let Some(parent_id) = parent_id
        && db
            .query_one(
                "SELECT id FROM drive_folders WHERE id = ? AND user_id = ?",
                &[SqlValue::from(parent_id), SqlValue::from(user_id)],
            )
            .await?
            .is_none()
    {
        return Err(ForgeError::NotFound(
            "destination folder not found".to_owned(),
        ));
    }
    let filename = filename
        .trim()
        .replace(['/', '\\', '\0'], "_")
        .chars()
        .take(180)
        .collect::<String>();
    if filename.is_empty() {
        return Err(ForgeError::BadRequest("filename is required".to_owned()));
    }
    let content_type = if content_type.trim().is_empty() {
        "application/octet-stream"
    } else {
        content_type.trim()
    };
    let id = generate_opaque_token("du")?;
    let part_count = total_size.div_ceil(DRIVE_UPLOAD_PART_BYTES);
    db.execute(
        "INSERT INTO drive_uploads (id, user_id, parent_id, filename, content_type, total_size, part_size, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()), SqlValue::from(user_id), SqlValue::from(parent_id),
            SqlValue::from(filename.as_str()), SqlValue::from(content_type),
            SqlValue::from(i64::try_from(total_size).unwrap_or(i64::MAX)),
            SqlValue::from(DRIVE_UPLOAD_PART_BYTES as i64), SqlValue::from(now), SqlValue::from(now.saturating_add(86_400)),
        ],
    ).await?;
    Ok(DriveUploadPlan {
        id,
        part_size: DRIVE_UPLOAD_PART_BYTES,
        part_count,
    })
}

/// Stores or replaces one ordered upload part in object storage.
pub async fn store_drive_upload_part(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    upload_id: &str,
    part_number: usize,
    body: Bytes,
    now: i64,
) -> Result<()> {
    let Some(upload) = db.query_one(
        "SELECT total_size, part_size, expires_at FROM drive_uploads WHERE id = ? AND user_id = ?",
        &[SqlValue::from(upload_id), SqlValue::from(user_id)],
    ).await? else { return Err(ForgeError::NotFound("upload not found".to_owned())); };
    let total = usize::try_from(upload.i64("total_size")?).unwrap_or(0);
    let part_size = usize::try_from(upload.i64("part_size")?).unwrap_or(0);
    if upload.i64("expires_at")? <= now || part_size == 0 {
        return Err(ForgeError::Conflict("upload expired".to_owned()));
    }
    let count = total.div_ceil(part_size);
    if part_number >= count {
        return Err(ForgeError::BadRequest(
            "part number is outside this upload".to_owned(),
        ));
    }
    let expected = part_size.min(total.saturating_sub(part_number.saturating_mul(part_size)));
    if body.len() != expected {
        return Err(ForgeError::BadRequest(
            "part size does not match the upload plan".to_owned(),
        ));
    }
    let key = format!("drive-upload/{user_id}/{upload_id}/{part_number}");
    store
        .put(&key, body.clone(), Some("application/octet-stream"))
        .await?;
    db.execute(
        "DELETE FROM drive_upload_parts WHERE upload_id = ? AND part_number = ?",
        &[
            SqlValue::from(upload_id),
            SqlValue::from(part_number as i64),
        ],
    )
    .await?;
    db.execute(
        "INSERT INTO drive_upload_parts (upload_id, part_number, storage_key, size_bytes, uploaded_at) VALUES (?, ?, ?, ?, ?)",
        &[SqlValue::from(upload_id), SqlValue::from(part_number as i64), SqlValue::from(key.as_str()), SqlValue::from(body.len() as i64), SqlValue::from(now)],
    ).await?;
    Ok(())
}

/// Completes an upload only when all ordered parts match the declared size.
pub async fn complete_drive_upload(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    upload_id: &str,
    now: i64,
) -> Result<DriveFile> {
    let Some(upload) = db.query_one(
        "SELECT parent_id, filename, content_type, total_size, part_size, expires_at FROM drive_uploads WHERE id = ? AND user_id = ?",
        &[SqlValue::from(upload_id), SqlValue::from(user_id)],
    ).await? else { return Err(ForgeError::NotFound("upload not found".to_owned())); };
    if upload.i64("expires_at")? <= now {
        return Err(ForgeError::Conflict("upload expired".to_owned()));
    }
    let total = usize::try_from(upload.i64("total_size")?).unwrap_or(0);
    let part_size = usize::try_from(upload.i64("part_size")?).unwrap_or(0);
    let expected_count = total.div_ceil(part_size);
    let parts = db.query(
        "SELECT part_number, storage_key, size_bytes FROM drive_upload_parts WHERE upload_id = ? ORDER BY part_number",
        &[SqlValue::from(upload_id)],
    ).await?;
    if parts.len() != expected_count {
        return Err(ForgeError::Conflict(
            "upload is missing one or more parts".to_owned(),
        ));
    }
    let mut bytes = Vec::with_capacity(total);
    let mut keys = Vec::with_capacity(parts.len());
    for (index, part) in parts.into_iter().enumerate() {
        if usize::try_from(part.i64("part_number")?).unwrap_or(usize::MAX) != index {
            return Err(ForgeError::Conflict(
                "upload parts are out of order".to_owned(),
            ));
        }
        let key = part.text("storage_key")?;
        let Some(object) = store.get(&key).await? else {
            return Err(ForgeError::Conflict(
                "an upload part is missing from storage".to_owned(),
            ));
        };
        if object.bytes.len() != usize::try_from(part.i64("size_bytes")?).unwrap_or(usize::MAX) {
            return Err(ForgeError::Conflict("upload part size changed".to_owned()));
        }
        bytes.extend_from_slice(&object.bytes);
        keys.push(key);
    }
    if bytes.len() != total {
        return Err(ForgeError::Conflict(
            "completed file size does not match its upload plan".to_owned(),
        ));
    }
    let file = upload_drive_file_in_folder(
        db,
        store,
        user_id,
        upload.opt_text("parent_id")?.as_deref(),
        &upload.text("filename")?,
        &upload.text("content_type")?,
        Bytes::from(bytes),
        now,
    )
    .await?;
    for key in keys {
        let _ = store.delete(&key).await;
    }
    db.execute(
        "DELETE FROM drive_uploads WHERE id = ? AND user_id = ?",
        &[SqlValue::from(upload_id), SqlValue::from(user_id)],
    )
    .await?;
    Ok(file)
}

/// Cancels an owned upload and removes stored parts.
pub async fn cancel_drive_upload(
    db: &dyn Database,
    store: &dyn ObjectStore,
    user_id: &str,
    upload_id: &str,
) -> Result<bool> {
    let parts = db
        .query(
            "SELECT storage_key FROM drive_upload_parts WHERE upload_id = ?",
            &[SqlValue::from(upload_id)],
        )
        .await?;
    let exists = db
        .query_one(
            "SELECT id FROM drive_uploads WHERE id = ? AND user_id = ?",
            &[SqlValue::from(upload_id), SqlValue::from(user_id)],
        )
        .await?
        .is_some();
    if !exists {
        return Ok(false);
    }
    for row in parts {
        let _ = store.delete(&row.text("storage_key")?).await;
    }
    db.execute(
        "DELETE FROM drive_uploads WHERE id = ? AND user_id = ?",
        &[SqlValue::from(upload_id), SqlValue::from(user_id)],
    )
    .await?;
    Ok(true)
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
            "SELECT id, user_id, filename, content_type, size_bytes, storage_key, created_at
             FROM drive_files
             WHERE id = ? AND (
                user_id = ? OR EXISTS (
                    SELECT 1 FROM drive_permissions p
                    WHERE p.file_id = drive_files.id AND p.shared_with_user_id = ?
                      AND p.permission IN ('read', 'write')
                )
             )",
            &[
                SqlValue::from(file_id),
                SqlValue::from(user_id),
                SqlValue::from(user_id),
            ],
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
        can_manage: r.text("user_id")? == user_id,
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
