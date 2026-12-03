//! Admin JSON backup export/restore and MBOX archive importer.

use std::collections::BTreeMap;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::authz::require;
use wasi_forge::db::SqlDialect;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::queue::MemoryQueue;
use wasi_forge::storage::ObjectStore;

use crate::access::MailboxScope;
use crate::admin::AdminOnlyPolicy;
use crate::inbound::{InboundJob, ingest_raw_email, process_inbound_job};
use crate::repo::User;

/// Full-state JSON backup envelope (foreign-key ordered).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupDocument {
    /// Backup schema format version.
    pub format_version: u32,
    /// Export timestamp (Unix seconds).
    pub exported_at: i64,
    /// Domains table rows.
    pub domains: Vec<BackupDomain>,
    /// Users table rows.
    pub users: Vec<BackupUser>,
    /// Mailboxes table rows.
    pub mailboxes: Vec<BackupMailbox>,
    /// Mailbox membership ACL rows.
    pub mailbox_members: Vec<BackupMailboxMember>,
    /// Folders table rows.
    pub folders: Vec<BackupFolder>,
    /// Messages table rows.
    pub messages: Vec<BackupMessage>,
    /// Domain branding rows.
    pub domain_branding: Vec<BackupBranding>,
    /// Contacts rows.
    pub contacts: Vec<BackupContact>,
    /// Application setting rows.
    #[serde(default)]
    pub app_settings: Vec<BackupAppSetting>,
    /// Security and administrative activity rows.
    #[serde(default)]
    pub audit_logs: Vec<BackupAuditLog>,
    /// Per-user preference rows.
    #[serde(default)]
    pub user_preferences: Vec<BackupUserPreferences>,
    /// Additional settings and administration tables in schema order.
    #[serde(default)]
    pub additional_tables: Vec<BackupTableRows>,
}

/// Rows for a migration-owned table not represented by a dedicated backup type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupTableRows {
    /// Allowlisted table name.
    pub table: String,
    /// Ordered column names.
    pub columns: Vec<String>,
    /// Rows encoded in the same column order.
    pub rows: Vec<Vec<serde_json::Value>>,
}

/// Configurable scheduled backup policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSettings {
    /// Whether scheduled backups are enabled.
    pub enabled: bool,
    /// Whether the schedule runs once per day.
    pub daily: bool,
    /// Number of days to retain completed backups.
    pub retention_days: u32,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            daily: true,
            retention_days: 30,
        }
    }
}

/// A completed backup stored in the configured object store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupJob {
    /// Backup job ID.
    pub id: String,
    /// Object-store key, when the job completed.
    pub storage_key: String,
    /// SHA-256 checksum of the JSON document.
    pub checksum: String,
    /// Serialized document size.
    pub size_bytes: i64,
    /// Creation timestamp.
    pub created_at: i64,
    /// Completion timestamp.
    pub completed_at: i64,
}

/// Loads the persisted backup policy, falling back to defaults.
pub async fn load_backup_settings(db: &dyn Database) -> Result<BackupSettings> {
    let sql = if db.dialect() == SqlDialect::Mysql {
        "SELECT `value` AS setting_value FROM app_settings WHERE `key` = 'backup'"
    } else {
        "SELECT value AS setting_value FROM app_settings WHERE key = 'backup'"
    };
    let Some(row) = db.query_one(sql, &[]).await? else {
        return Ok(BackupSettings::default());
    };
    Ok(serde_json::from_str(&row.text("setting_value")?)
        .unwrap_or_else(|_| BackupSettings::default()))
}

/// Saves the backup policy in `app_settings`.
pub async fn save_backup_settings(
    db: &dyn Database,
    settings: &BackupSettings,
    now: i64,
) -> Result<()> {
    let value = serde_json::to_string(settings)
        .map_err(|error| ForgeError::Internal(format!("serialize backup settings: {error}")))?;
    let sql = if db.dialect() == SqlDialect::Mysql {
        "INSERT INTO app_settings (`key`, `value`, updated_at) VALUES ('backup', ?, ?) ON DUPLICATE KEY UPDATE `value` = VALUES(`value`), updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO app_settings (key, value, updated_at) VALUES ('backup', ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at"
    };
    db.execute(sql, &[SqlValue::from(value.as_str()), SqlValue::from(now)])
        .await?;
    Ok(())
}

/// Returns per-table row counts after validating the backup's table allowlist and shape.
pub fn preview_backup(doc: &BackupDocument) -> Result<BTreeMap<String, usize>> {
    if doc.format_version != 1 {
        return Err(ForgeError::BadRequest(
            "unsupported backup format version".to_owned(),
        ));
    }
    let mut counts = BTreeMap::from([
        ("domains".to_owned(), doc.domains.len()),
        ("users".to_owned(), doc.users.len()),
        ("mailboxes".to_owned(), doc.mailboxes.len()),
        ("mailbox_members".to_owned(), doc.mailbox_members.len()),
        ("folders".to_owned(), doc.folders.len()),
        ("messages".to_owned(), doc.messages.len()),
        ("contacts".to_owned(), doc.contacts.len()),
        ("app_settings".to_owned(), doc.app_settings.len()),
        ("audit_logs".to_owned(), doc.audit_logs.len()),
        ("user_preferences".to_owned(), doc.user_preferences.len()),
    ]);
    for table in &doc.additional_tables {
        let Some((_, columns)) = ADDITIONAL_BACKUP_TABLES
            .iter()
            .find(|(name, _)| *name == table.table)
        else {
            return Err(ForgeError::BadRequest(format!(
                "backup contains an unsupported table: {}",
                table.table
            )));
        };
        if table.columns
            != columns
                .iter()
                .map(|column| (*column).to_owned())
                .collect::<Vec<_>>()
            || table
                .rows
                .iter()
                .any(|row| row.len() != table.columns.len())
        {
            return Err(ForgeError::BadRequest(format!(
                "backup table shape is invalid: {}",
                table.table
            )));
        }
        counts.insert(table.table.clone(), table.rows.len());
    }
    Ok(counts)
}

/// Creates and stores one complete JSON backup, recording its checksum and size.
pub async fn create_backup_job(
    db: &dyn Database,
    store: &dyn ObjectStore,
    actor_id: Option<&str>,
    now: i64,
) -> Result<BackupJob> {
    let doc = export_backup_contents(db, now).await?;
    let bytes = serde_json::to_vec(&doc)
        .map_err(|error| ForgeError::Internal(format!("serialize backup: {error}")))?;
    let id = generate_opaque_token("bkp")?;
    let storage_key = format!("backups/{id}.json");
    let checksum = hex::encode(Sha256::digest(&bytes));
    let size_bytes = i64::try_from(bytes.len())
        .map_err(|_| ForgeError::Internal("backup size is too large".to_owned()))?;
    store
        .put(&storage_key, Bytes::from(bytes), Some("application/json"))
        .await?;
    if let Err(error) = db
        .execute(
            "INSERT INTO backup_jobs (id, actor_user_id, status, storage_key, checksum, size_bytes, created_at, completed_at) VALUES (?, ?, 'completed', ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id.as_str()),
                SqlValue::from(actor_id),
                SqlValue::from(storage_key.as_str()),
                SqlValue::from(checksum.as_str()),
                SqlValue::from(size_bytes),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await
    {
        let _ = store.delete(&storage_key).await;
        return Err(error);
    }
    Ok(BackupJob {
        id,
        storage_key,
        checksum,
        size_bytes,
        created_at: now,
        completed_at: now,
    })
}

/// Runs the daily backup when enabled and applies the configured retention period.
pub async fn run_scheduled_backup(
    db: &dyn Database,
    store: &dyn ObjectStore,
    now: i64,
) -> Result<Option<BackupJob>> {
    let settings = load_backup_settings(db).await?;
    if !settings.enabled || !settings.daily {
        return Ok(None);
    }
    let last = db
        .query_one(
            "SELECT MAX(completed_at) AS completed_at FROM backup_jobs WHERE status = 'completed'",
            &[],
        )
        .await?;
    if last
        .and_then(|row| row.opt_i64("completed_at").ok().flatten())
        .is_some_and(|completed| completed > now.saturating_sub(86_400))
    {
        return Ok(None);
    }
    let backup = create_backup_job(db, store, None, now).await?;
    let cutoff = now.saturating_sub(i64::from(settings.retention_days).saturating_mul(86_400));
    let expired = db
        .query(
            "SELECT id, storage_key FROM backup_jobs WHERE created_at < ?",
            &[SqlValue::from(cutoff)],
        )
        .await?;
    for row in &expired {
        if let Some(key) = row.opt_text("storage_key")? {
            store.delete(&key).await?;
        }
    }
    db.execute(
        "DELETE FROM backup_jobs WHERE created_at < ?",
        &[SqlValue::from(cutoff)],
    )
    .await?;
    Ok(Some(backup))
}

const ADDITIONAL_BACKUP_TABLES: &[(&str, &[&str])] = &[
    (
        "mailbox_agent_settings",
        &[
            "mailbox_id",
            "enabled",
            "instructions",
            "allowed_tools_json",
            "require_approval_send",
            "updated_at",
        ],
    ),
    (
        "agent_conversations",
        &[
            "id",
            "user_id",
            "mailbox_id",
            "title",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "agent_chat_messages",
        &[
            "id",
            "conversation_id",
            "role",
            "content",
            "tool_trace_json",
            "created_at",
        ],
    ),
    (
        "agent_chat_attachments",
        &[
            "id",
            "user_id",
            "conversation_id",
            "message_id",
            "kind",
            "filename",
            "content_type",
            "size_bytes",
            "storage_key",
            "source_attachment_id",
            "source_message_id",
            "text_content",
            "created_at",
        ],
    ),
    (
        "agent_send_approvals",
        &[
            "id",
            "user_id",
            "conversation_id",
            "request_json",
            "status",
            "created_at",
            "decided_at",
        ],
    ),
    (
        "agent_jobs",
        &[
            "id",
            "user_id",
            "conversation_id",
            "job_type",
            "input_text",
            "status",
            "progress",
            "result",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "drive_folders",
        &[
            "id",
            "user_id",
            "parent_id",
            "name",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "drive_files",
        &[
            "id",
            "user_id",
            "filename",
            "content_type",
            "size_bytes",
            "storage_key",
            "created_at",
            "parent_id",
        ],
    ),
    (
        "drive_permissions",
        &[
            "id",
            "owner_user_id",
            "shared_with_user_id",
            "file_id",
            "permission",
            "created_at",
        ],
    ),
    (
        "drive_public_shares",
        &[
            "id",
            "user_id",
            "file_id",
            "token_hash",
            "expires_at",
            "password_hash",
            "download_count",
            "created_at",
        ],
    ),
    (
        "drive_uploads",
        &[
            "id",
            "user_id",
            "parent_id",
            "filename",
            "content_type",
            "total_size",
            "part_size",
            "created_at",
            "expires_at",
        ],
    ),
    (
        "drive_upload_parts",
        &[
            "upload_id",
            "part_number",
            "storage_key",
            "size_bytes",
            "uploaded_at",
        ],
    ),
    (
        "booking_events",
        &[
            "id",
            "user_id",
            "title",
            "slug",
            "duration_minutes",
            "buffer_minutes",
            "availability",
            "enabled",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "push_subscriptions",
        &[
            "id",
            "user_id",
            "endpoint",
            "endpoint_hash",
            "p256dh",
            "auth_secret",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "calendar_events",
        &[
            "id",
            "user_id",
            "uid",
            "title",
            "description",
            "location",
            "starts_at",
            "ends_at",
            "all_day",
            "created_at",
            "updated_at",
            "reminder_minutes",
            "reminder_sent_at",
        ],
    ),
    (
        "email_templates",
        &[
            "id",
            "user_id",
            "name",
            "subject",
            "body_html",
            "body_text",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "message_tracking",
        &["message_id", "token_hash", "created_at"],
    ),
    (
        "message_opens",
        &["id", "message_id", "opened_at", "user_agent"],
    ),
    (
        "follow_ups",
        &[
            "id",
            "message_id",
            "mailbox_id",
            "thread_id",
            "due_at",
            "status",
            "created_at",
            "triggered_at",
        ],
    ),
    (
        "invites",
        &[
            "id",
            "token_hash",
            "email",
            "created_by",
            "created_at",
            "expires_at",
            "used_at",
        ],
    ),
    (
        "api_keys",
        &[
            "id",
            "user_id",
            "name",
            "key_hash",
            "key_prefix",
            "kind",
            "scopes",
            "mailbox_ids",
            "scopes_json",
            "mailbox_ids_json",
            "created_at",
            "last_used_at",
            "expires_at",
            "revoked_at",
        ],
    ),
    (
        "app_passwords",
        &[
            "id",
            "user_id",
            "label",
            "password_hash",
            "created_at",
            "last_used_at",
            "revoked_at",
        ],
    ),
    (
        "inbox_rules",
        &[
            "id",
            "user_id",
            "mailbox_id",
            "name",
            "match_mode",
            "enabled",
            "priority",
            "conditions_json",
            "actions_json",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "auto_replies",
        &[
            "mailbox_id",
            "enabled",
            "subject",
            "body_text",
            "starts_at",
            "ends_at",
            "once_per_days",
            "updated_at",
        ],
    ),
    (
        "auto_reply_deliveries",
        &[
            "id",
            "mailbox_id",
            "recipient_hash",
            "window_start",
            "sent_at",
            "sender_address",
            "last_sent_at",
        ],
    ),
    (
        "realtime_events",
        &[
            "id",
            "mailbox_id",
            "event_type",
            "payload_json",
            "timestamp",
        ],
    ),
    (
        "mailbox_aliases",
        &["id", "mailbox_id", "address", "display_name", "created_at"],
    ),
    (
        "mailbox_settings",
        &[
            "mailbox_id",
            "signature",
            "sharing_enabled",
            "trash_retention_days",
            "updated_at",
            "avatar_key",
        ],
    ),
    (
        "import_jobs",
        &[
            "id",
            "user_id",
            "mailbox_id",
            "source",
            "status",
            "filename",
            "progress",
            "error",
            "cursor",
            "cursor_bytes",
            "total",
            "imported",
            "skipped",
            "failed",
            "spec_json",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "spam_rules",
        &[
            "id",
            "field",
            "pattern",
            "action",
            "priority",
            "enabled",
            "created_at",
        ],
    ),
    (
        "spam_training",
        &[
            "id",
            "message_id",
            "mailbox_id",
            "label",
            "trained_by",
            "created_at",
        ],
    ),
    (
        "webhooks",
        &[
            "id",
            "name",
            "target_url",
            "secret_box",
            "events_json",
            "enabled",
            "retry_limit",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "webhook_deliveries",
        &[
            "id",
            "webhook_id",
            "event_type",
            "payload_json",
            "status",
            "attempts",
            "next_attempt_at",
            "response_code",
            "response_body",
            "created_at",
            "delivered_at",
        ],
    ),
    (
        "admin_api_keys",
        &[
            "id",
            "name",
            "key_hash",
            "key_prefix",
            "scopes_json",
            "created_at",
            "last_used_at",
            "expires_at",
            "revoked_at",
        ],
    ),
    (
        "backup_jobs",
        &[
            "id",
            "actor_user_id",
            "status",
            "storage_key",
            "checksum",
            "size_bytes",
            "error",
            "created_at",
            "completed_at",
        ],
    ),
    (
        "ai_usage",
        &[
            "id",
            "user_id",
            "model",
            "request_type",
            "input_tokens",
            "output_tokens",
            "cost_micros",
            "created_at",
        ],
    ),
    (
        "routing_rules",
        &[
            "id",
            "domain_id",
            "mailbox_id",
            "match_field",
            "match_value",
            "action",
            "action_value",
            "priority",
            "enabled",
            "phase",
        ],
    ),
    (
        "domain_provider_state",
        &["domain_id", "provider", "state_box", "updated_at"],
    ),
    (
        "outbound_jobs",
        &[
            "message_id",
            "provider",
            "status",
            "attempts",
            "last_error",
            "provider_message_id",
            "next_attempt_at",
            "created_at",
            "updated_at",
        ],
    ),
];

/// Serialized application setting row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupAppSetting {
    /// Setting key.
    pub key: String,
    /// Setting value.
    pub value: String,
    /// Update timestamp.
    pub updated_at: i64,
}

/// Serialized audit event row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupAuditLog {
    /// Audit event ID.
    pub id: String,
    /// Optional actor user ID.
    pub actor_user_id: Option<String>,
    /// Action key.
    pub action: String,
    /// Optional target type.
    pub target_type: Option<String>,
    /// Optional target ID.
    pub target_id: Option<String>,
    /// JSON event metadata.
    pub meta_json: String,
    /// Optional source IP.
    pub ip: Option<String>,
    /// Creation timestamp.
    pub created_at: i64,
}

/// Serialized user-preference row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupUserPreferences {
    /// User ID.
    pub user_id: String,
    /// JSON preference document.
    pub prefs_json: String,
    /// Update timestamp.
    pub updated_at: i64,
}

/// Serialized domain row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupDomain {
    /// Domain ID.
    pub id: String,
    /// Domain DNS name.
    pub name: String,
    /// Configured outbound provider.
    #[serde(default = "default_none_provider")]
    pub sending_provider: String,
    /// Configured inbound provider.
    #[serde(default = "default_none_provider")]
    pub receiving_provider: String,
    /// DNS management mode.
    #[serde(default = "default_manual_dns_mode")]
    pub dns_mode: String,
    /// Cloudflare zone ID, when managed through Cloudflare.
    #[serde(default)]
    pub cf_zone_id: Option<String>,
    /// Domain setup status.
    #[serde(default = "default_active_domain_status")]
    pub status: String,
    /// Creation timestamp.
    pub created_at: i64,
}

fn default_none_provider() -> String {
    "none".to_owned()
}

fn default_manual_dns_mode() -> String {
    "manual".to_owned()
}

fn default_active_domain_status() -> String {
    "active".to_owned()
}

/// Serialized user row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupUser {
    /// User ID.
    pub id: String,
    /// Email address.
    pub email: String,
    /// Display name.
    pub display_name: String,
    /// Optional stable public booking slug.
    #[serde(default)]
    pub booking_slug: Option<String>,
    /// Password hash or `!passkey-only`.
    pub password_hash: String,
    /// Role.
    pub role: String,
    /// Disabled flag.
    pub disabled: bool,
    /// Creation timestamp.
    pub created_at: i64,
}

/// Serialized mailbox row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMailbox {
    /// Mailbox ID.
    pub id: String,
    /// Domain ID.
    pub domain_id: String,
    /// Email address.
    pub address: String,
    /// Display name.
    pub display_name: String,
    /// Shared flag.
    pub is_shared: bool,
    /// Creation timestamp.
    pub created_at: i64,
}

/// Serialized mailbox membership row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMailboxMember {
    /// Mailbox ID.
    pub mailbox_id: String,
    /// User ID.
    pub user_id: String,
    /// Permission level.
    pub permission: String,
    /// Creation timestamp.
    pub created_at: i64,
}

/// Serialized folder row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFolder {
    /// Folder ID.
    pub id: String,
    /// Mailbox ID.
    pub mailbox_id: String,
    /// Folder slug.
    pub slug: String,
    /// Folder display name.
    pub name: String,
    /// Optional system role.
    pub system_role: Option<String>,
    /// Sort order.
    pub sort_order: i64,
}

/// Serialized message row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMessage {
    /// Message ID.
    pub id: String,
    /// Mailbox ID.
    pub mailbox_id: String,
    /// Folder ID.
    pub folder_id: String,
    /// Thread ID.
    pub thread_id: String,
    /// Optional RFC 5322 Message-ID.
    pub rfc_message_id: Option<String>,
    /// Sender display name.
    pub sender_name: String,
    /// Sender address.
    pub sender_address: String,
    /// Recipient addresses.
    pub recipient_addresses: String,
    /// Subject.
    pub subject: String,
    /// Snippet.
    pub snippet: String,
    /// Plain text body.
    pub body_text: String,
    /// Optional HTML body.
    pub body_html: Option<String>,
    /// Read flag.
    pub is_read: bool,
    /// Starred flag.
    pub is_starred: bool,
    /// Received timestamp.
    pub received_at: i64,
}

/// Serialized domain branding row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupBranding {
    /// Domain ID.
    pub domain_id: String,
    /// App title.
    pub app_name: String,
    /// Optional logo URL.
    pub logo_url: Option<String>,
    /// Accent color.
    pub accent_color: String,
    /// Last updated timestamp.
    pub updated_at: i64,
}

/// Serialized contact row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupContact {
    /// Contact ID.
    pub id: String,
    /// Owner user ID.
    pub user_id: String,
    /// Full name.
    pub full_name: String,
    /// Optional email.
    pub email: Option<String>,
    /// Whether this sender is blocked.
    #[serde(default)]
    pub is_blocked: bool,
    /// Object-store key for an uploaded avatar.
    #[serde(default)]
    pub avatar_key: Option<String>,
    /// Most recent inbound or outbound contact timestamp.
    #[serde(default)]
    pub last_contacted_at: Option<i64>,
    /// Creation timestamp.
    pub created_at: i64,
    /// Update timestamp.
    pub updated_at: i64,
}

/// Exports a full JSON backup document (admin only).
pub async fn export_backup(
    db: &dyn Database,
    actor: &User,
    now_unix: i64,
) -> Result<BackupDocument> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    export_backup_contents(db, now_unix).await
}

async fn export_backup_contents(db: &dyn Database, now_unix: i64) -> Result<BackupDocument> {
    let mut domains = Vec::new();
    for r in db
        .query(
            "SELECT id, name, sending_provider, receiving_provider, dns_mode, cf_zone_id, status, created_at FROM domains ORDER BY id",
            &[],
        )
        .await?
    {
        domains.push(BackupDomain {
            id: r.text("id")?,
            name: r.text("name")?,
            sending_provider: r.text("sending_provider")?,
            receiving_provider: r.text("receiving_provider")?,
            dns_mode: r.text("dns_mode")?,
            cf_zone_id: r.opt_text("cf_zone_id")?,
            status: r.text("status")?,
            created_at: r.i64("created_at")?,
        });
    }

    let mut users = Vec::new();
    for r in db
        .query(
            "SELECT id, email, display_name, password_hash, role, disabled, created_at, booking_slug FROM users ORDER BY id",
            &[],
        )
        .await?
    {
        users.push(BackupUser {
            id: r.text("id")?,
            email: r.text("email")?,
            display_name: r.text("display_name")?,
            booking_slug: r.opt_text("booking_slug")?,
            password_hash: r.text("password_hash")?,
            role: r.text("role")?,
            disabled: r.bool("disabled")?,
            created_at: r.i64("created_at")?,
        });
    }

    let mut mailboxes = Vec::new();
    for r in db
        .query(
            "SELECT id, domain_id, address, display_name, is_shared, created_at FROM mailboxes ORDER BY id",
            &[],
        )
        .await?
    {
        mailboxes.push(BackupMailbox {
            id: r.text("id")?,
            domain_id: r.text("domain_id")?,
            address: r.text("address")?,
            display_name: r.text("display_name")?,
            is_shared: r.bool("is_shared")?,
            created_at: r.i64("created_at")?,
        });
    }

    let mut mailbox_members = Vec::new();
    for r in db
        .query(
            "SELECT mailbox_id, user_id, permission, created_at FROM mailbox_members ORDER BY mailbox_id, user_id",
            &[],
        )
        .await?
    {
        mailbox_members.push(BackupMailboxMember {
            mailbox_id: r.text("mailbox_id")?,
            user_id: r.text("user_id")?,
            permission: r.text("permission")?,
            created_at: r.i64("created_at")?,
        });
    }

    let mut folders = Vec::new();
    for r in db
        .query(
            "SELECT id, mailbox_id, slug, name, system_role, sort_order FROM folders ORDER BY id",
            &[],
        )
        .await?
    {
        folders.push(BackupFolder {
            id: r.text("id")?,
            mailbox_id: r.text("mailbox_id")?,
            slug: r.text("slug")?,
            name: r.text("name")?,
            system_role: r.opt_text("system_role")?,
            sort_order: r.i64("sort_order")?,
        });
    }

    let mut messages = Vec::new();
    for r in db
        .query(
            "SELECT id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
                    recipient_addresses, subject, snippet, body_text, body_html, is_read, is_starred, received_at
             FROM messages ORDER BY received_at ASC, id ASC",
            &[],
        )
        .await?
    {
        messages.push(BackupMessage {
            id: r.text("id")?,
            mailbox_id: r.text("mailbox_id")?,
            folder_id: r.text("folder_id")?,
            thread_id: r.text("thread_id")?,
            rfc_message_id: r.opt_text("rfc_message_id")?,
            sender_name: r.text("sender_name")?,
            sender_address: r.text("sender_address")?,
            recipient_addresses: r.text("recipient_addresses")?,
            subject: r.text("subject")?,
            snippet: r.text("snippet")?,
            body_text: r.text("body_text")?,
            body_html: r.opt_text("body_html")?,
            is_read: r.bool("is_read")?,
            is_starred: r.bool("is_starred")?,
            received_at: r.i64("received_at")?,
        });
    }

    let mut domain_branding = Vec::new();
    for r in db
        .query(
            "SELECT domain_id, app_name, logo_url, accent_color, updated_at FROM domain_branding",
            &[],
        )
        .await?
    {
        domain_branding.push(BackupBranding {
            domain_id: r.text("domain_id")?,
            app_name: r.text("app_name")?,
            logo_url: r.opt_text("logo_url")?,
            accent_color: r.text("accent_color")?,
            updated_at: r.i64("updated_at")?,
        });
    }

    let mut contacts = Vec::new();
    for r in db
        .query(
            "SELECT id, user_id, full_name, email, is_blocked, avatar_key, last_contacted_at,
                    created_at, updated_at FROM contacts ORDER BY id",
            &[],
        )
        .await?
    {
        contacts.push(BackupContact {
            id: r.text("id")?,
            user_id: r.text("user_id")?,
            full_name: r.text("full_name")?,
            email: r.opt_text("email")?,
            is_blocked: r.bool("is_blocked")?,
            avatar_key: r.opt_text("avatar_key")?,
            last_contacted_at: r.opt_i64("last_contacted_at")?,
            created_at: r.i64("created_at")?,
            updated_at: r.i64("updated_at")?,
        });
    }

    let mut app_settings = Vec::new();
    let app_settings_query = match db.dialect() {
        SqlDialect::Mysql => {
            "SELECT `key` AS setting_key, `value` AS setting_value, updated_at FROM app_settings ORDER BY `key`"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "SELECT key AS setting_key, value AS setting_value, updated_at FROM app_settings ORDER BY key"
        }
    };
    for r in db.query(app_settings_query, &[]).await? {
        app_settings.push(BackupAppSetting {
            key: r.text("setting_key")?,
            value: r.text("setting_value")?,
            updated_at: r.i64("updated_at")?,
        });
    }

    let mut audit_logs = Vec::new();
    for r in db
        .query(
            "SELECT id, actor_user_id, action, target_type, target_id, meta_json, ip, created_at
             FROM audit_logs ORDER BY created_at ASC, id ASC",
            &[],
        )
        .await?
    {
        audit_logs.push(BackupAuditLog {
            id: r.text("id")?,
            actor_user_id: r.opt_text("actor_user_id")?,
            action: r.text("action")?,
            target_type: r.opt_text("target_type")?,
            target_id: r.opt_text("target_id")?,
            meta_json: r.text("meta_json")?,
            ip: r.opt_text("ip")?,
            created_at: r.i64("created_at")?,
        });
    }

    let mut user_preferences = Vec::new();
    for r in db
        .query(
            "SELECT user_id, prefs_json, updated_at FROM user_preferences ORDER BY user_id",
            &[],
        )
        .await?
    {
        user_preferences.push(BackupUserPreferences {
            user_id: r.text("user_id")?,
            prefs_json: r.text("prefs_json")?,
            updated_at: r.i64("updated_at")?,
        });
    }

    let mut additional_tables = Vec::new();
    for (table, columns) in ADDITIONAL_BACKUP_TABLES {
        let column_list = columns.join(", ");
        let query = format!("SELECT {column_list} FROM {table}");
        let mut rows = Vec::new();
        for row in db.query(&query, &[]).await? {
            let mut values = Vec::with_capacity(columns.len());
            for column in *columns {
                let value = match row.get(column) {
                    Some(SqlValue::Null) => serde_json::Value::Null,
                    Some(SqlValue::Integer(value)) => serde_json::Value::from(*value),
                    Some(SqlValue::Real(value)) => serde_json::Number::from_f64(*value)
                        .map_or(serde_json::Value::Null, serde_json::Value::Number),
                    Some(SqlValue::Text(value)) => serde_json::Value::String(value.clone()),
                    Some(SqlValue::Blob(value)) => {
                        serde_json::Value::String(format!("hex:{}", hex::encode(value)))
                    }
                    None => {
                        return Err(ForgeError::Internal(format!(
                            "backup row for {table} omitted {column}"
                        )));
                    }
                };
                values.push(value);
            }
            rows.push(values);
        }
        additional_tables.push(BackupTableRows {
            table: (*table).to_owned(),
            columns: columns.iter().map(|column| (*column).to_owned()).collect(),
            rows,
        });
    }

    Ok(BackupDocument {
        format_version: 1,
        exported_at: now_unix,
        domains,
        users,
        mailboxes,
        mailbox_members,
        folders,
        messages,
        domain_branding,
        contacts,
        app_settings,
        audit_logs,
        user_preferences,
        additional_tables,
    })
}

/// Restores a [`BackupDocument`] idempotently in foreign-key dependency order (admin only).
pub async fn restore_backup(
    db: &dyn Database,
    actor: &User,
    doc: &BackupDocument,
) -> Result<usize> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    let mut restored = 0usize;

    for d in &doc.domains {
        db.execute(
            "INSERT OR IGNORE INTO domains (id, name, sending_provider, receiving_provider, dns_mode, cf_zone_id, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(d.id.as_str()),
                SqlValue::from(d.name.as_str()),
                SqlValue::from(d.sending_provider.as_str()),
                SqlValue::from(d.receiving_provider.as_str()),
                SqlValue::from(d.dns_mode.as_str()),
                SqlValue::from(d.cf_zone_id.as_deref()),
                SqlValue::from(d.status.as_str()),
                SqlValue::from(d.created_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for u in &doc.users {
        db.execute(
            "INSERT OR IGNORE INTO users (id, email, display_name, password_hash, role, disabled, created_at, booking_slug)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(u.id.as_str()),
                SqlValue::from(u.email.as_str()),
                SqlValue::from(u.display_name.as_str()),
                SqlValue::from(u.password_hash.as_str()),
                SqlValue::from(u.role.as_str()),
                SqlValue::from(u.disabled),
                SqlValue::from(u.created_at),
                SqlValue::from(u.booking_slug.as_deref()),
            ],
        )
        .await?;
        restored += 1;
    }

    for m in &doc.mailboxes {
        db.execute(
            "INSERT OR IGNORE INTO mailboxes (id, domain_id, address, display_name, is_shared, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(m.id.as_str()),
                SqlValue::from(m.domain_id.as_str()),
                SqlValue::from(m.address.as_str()),
                SqlValue::from(m.display_name.as_str()),
                SqlValue::from(m.is_shared),
                SqlValue::from(m.created_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for mm in &doc.mailbox_members {
        db.execute(
            "INSERT OR IGNORE INTO mailbox_members (mailbox_id, user_id, permission, created_at)
             VALUES (?, ?, ?, ?)",
            &[
                SqlValue::from(mm.mailbox_id.as_str()),
                SqlValue::from(mm.user_id.as_str()),
                SqlValue::from(mm.permission.as_str()),
                SqlValue::from(mm.created_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for f in &doc.folders {
        db.execute(
            "INSERT OR IGNORE INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
             VALUES (?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(f.id.as_str()),
                SqlValue::from(f.mailbox_id.as_str()),
                SqlValue::from(f.slug.as_str()),
                SqlValue::from(f.name.as_str()),
                SqlValue::from(f.system_role.clone()),
                SqlValue::from(f.sort_order),
            ],
        )
        .await?;
        restored += 1;
    }

    for msg in &doc.messages {
        db.execute(
            "INSERT OR IGNORE INTO messages
                (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
                 recipient_addresses, subject, snippet, body_text, body_html, is_read, is_starred, received_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(msg.id.as_str()),
                SqlValue::from(msg.mailbox_id.as_str()),
                SqlValue::from(msg.folder_id.as_str()),
                SqlValue::from(msg.thread_id.as_str()),
                SqlValue::from(msg.rfc_message_id.clone()),
                SqlValue::from(msg.sender_name.as_str()),
                SqlValue::from(msg.sender_address.as_str()),
                SqlValue::from(msg.recipient_addresses.as_str()),
                SqlValue::from(msg.subject.as_str()),
                SqlValue::from(msg.snippet.as_str()),
                SqlValue::from(msg.body_text.as_str()),
                SqlValue::from(msg.body_html.clone()),
                SqlValue::from(msg.is_read),
                SqlValue::from(msg.is_starred),
                SqlValue::from(msg.received_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for b in &doc.domain_branding {
        db.execute(
            "INSERT OR IGNORE INTO domain_branding (domain_id, app_name, logo_url, accent_color, updated_at)
             VALUES (?, ?, ?, ?, ?)",
            &[
                SqlValue::from(b.domain_id.as_str()),
                SqlValue::from(b.app_name.as_str()),
                SqlValue::from(b.logo_url.clone()),
                SqlValue::from(b.accent_color.as_str()),
                SqlValue::from(b.updated_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for c in &doc.contacts {
        db.execute(
            "INSERT OR IGNORE INTO contacts
                (id, user_id, full_name, email, is_blocked, avatar_key, last_contacted_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(c.id.as_str()),
                SqlValue::from(c.user_id.as_str()),
                SqlValue::from(c.full_name.as_str()),
                SqlValue::from(c.email.clone()),
                SqlValue::from(c.is_blocked),
                SqlValue::from(c.avatar_key.clone()),
                SqlValue::from(c.last_contacted_at),
                SqlValue::from(c.created_at),
                SqlValue::from(c.updated_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for setting in &doc.app_settings {
        let insert = match db.dialect() {
            SqlDialect::Mysql => {
                "INSERT IGNORE INTO app_settings (`key`, `value`, updated_at) VALUES (?, ?, ?)"
            }
            SqlDialect::Sqlite => {
                "INSERT OR IGNORE INTO app_settings (key, value, updated_at) VALUES (?, ?, ?)"
            }
            SqlDialect::Postgres => {
                "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT (key) DO NOTHING"
            }
        };
        db.execute(
            insert,
            &[
                SqlValue::from(setting.key.as_str()),
                SqlValue::from(setting.value.as_str()),
                SqlValue::from(setting.updated_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for event in &doc.audit_logs {
        let insert = match db.dialect() {
            SqlDialect::Mysql => {
                "INSERT IGNORE INTO audit_logs (id, actor_user_id, action, target_type, target_id, meta_json, ip, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)"
            }
            SqlDialect::Sqlite => {
                "INSERT OR IGNORE INTO audit_logs (id, actor_user_id, action, target_type, target_id, meta_json, ip, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)"
            }
            SqlDialect::Postgres => {
                "INSERT INTO audit_logs (id, actor_user_id, action, target_type, target_id, meta_json, ip, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO NOTHING"
            }
        };
        db.execute(
            insert,
            &[
                SqlValue::from(event.id.as_str()),
                SqlValue::from(event.actor_user_id.clone()),
                SqlValue::from(event.action.as_str()),
                SqlValue::from(event.target_type.clone()),
                SqlValue::from(event.target_id.clone()),
                SqlValue::from(event.meta_json.as_str()),
                SqlValue::from(event.ip.clone()),
                SqlValue::from(event.created_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for preferences in &doc.user_preferences {
        let insert = match db.dialect() {
            SqlDialect::Mysql => {
                "INSERT IGNORE INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)"
            }
            SqlDialect::Sqlite => {
                "INSERT OR IGNORE INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)"
            }
            SqlDialect::Postgres => {
                "INSERT INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?) ON CONFLICT (user_id) DO NOTHING"
            }
        };
        db.execute(
            insert,
            &[
                SqlValue::from(preferences.user_id.as_str()),
                SqlValue::from(preferences.prefs_json.as_str()),
                SqlValue::from(preferences.updated_at),
            ],
        )
        .await?;
        restored += 1;
    }

    for table in &doc.additional_tables {
        let Some((_, expected_columns)) = ADDITIONAL_BACKUP_TABLES
            .iter()
            .find(|(name, _)| *name == table.table)
        else {
            return Err(ForgeError::BadRequest(format!(
                "backup contains an unsupported table: {}",
                table.table
            )));
        };
        if table
            .columns
            .iter()
            .map(String::as_str)
            .ne(expected_columns.iter().copied())
        {
            return Err(ForgeError::BadRequest(format!(
                "backup columns do not match table {}",
                table.table
            )));
        }
        let column_list = table.columns.join(", ");
        let placeholders = vec!["?"; table.columns.len()].join(", ");
        let insert = match db.dialect() {
            SqlDialect::Mysql => {
                format!(
                    "INSERT IGNORE INTO {} ({column_list}) VALUES ({placeholders})",
                    table.table
                )
            }
            SqlDialect::Sqlite => {
                format!(
                    "INSERT OR IGNORE INTO {} ({column_list}) VALUES ({placeholders})",
                    table.table
                )
            }
            SqlDialect::Postgres => {
                format!(
                    "INSERT INTO {} ({column_list}) VALUES ({placeholders}) ON CONFLICT DO NOTHING",
                    table.table
                )
            }
        };
        let folder_parent_columns = if table.table == "drive_folders" {
            let id_index = table
                .columns
                .iter()
                .position(|column| column == "id")
                .ok_or_else(|| {
                    ForgeError::BadRequest("backup drive_folders table has no id column".to_owned())
                })?;
            let parent_index = table
                .columns
                .iter()
                .position(|column| column == "parent_id")
                .ok_or_else(|| {
                    ForgeError::BadRequest(
                        "backup drive_folders table has no parent_id column".to_owned(),
                    )
                })?;
            Some((id_index, parent_index))
        } else {
            None
        };
        let mut folder_parents = Vec::new();
        for row in &table.rows {
            if row.len() != table.columns.len() {
                return Err(ForgeError::BadRequest(format!(
                    "backup row has an invalid column count for {}",
                    table.table
                )));
            }
            let mut params = Vec::with_capacity(row.len());
            for value in row {
                params.push(match value {
                    serde_json::Value::Null => SqlValue::Null,
                    serde_json::Value::Bool(value) => SqlValue::from(*value),
                    serde_json::Value::Number(value) => value.as_i64().map_or_else(
                        || value.as_f64().map_or(SqlValue::Null, SqlValue::from),
                        SqlValue::from,
                    ),
                    serde_json::Value::String(value) => {
                        if let Some(encoded) = value.strip_prefix("hex:") {
                            SqlValue::from(hex::decode(encoded).map_err(|error| {
                                ForgeError::BadRequest(format!(
                                    "backup contains invalid binary data: {error}"
                                ))
                            })?)
                        } else {
                            SqlValue::from(value.as_str())
                        }
                    }
                    serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                        return Err(ForgeError::BadRequest(
                            "backup table values must be scalar".to_owned(),
                        ));
                    }
                });
            }
            let folder_parent = if let Some((id_index, parent_index)) = folder_parent_columns {
                let id = row[id_index]
                    .as_str()
                    .ok_or_else(|| {
                        ForgeError::BadRequest("backup drive folder id must be text".to_owned())
                    })?
                    .to_owned();
                let parent_id = row[parent_index].as_str().map(str::to_owned);
                params[parent_index] = SqlValue::Null;
                Some((id, parent_id))
            } else {
                None
            };
            let inserted = db.execute(&insert, &params).await?;
            if inserted > 0
                && let Some(folder_parent) = folder_parent
            {
                folder_parents.push(folder_parent);
            }
            restored += 1;
        }
        for (id, parent_id) in folder_parents {
            db.execute(
                "UPDATE drive_folders SET parent_id = ? WHERE id = ?",
                &[
                    SqlValue::from(parent_id.as_deref()),
                    SqlValue::from(id.as_str()),
                ],
            )
            .await?;
        }
    }

    Ok(restored)
}

/// Splits an MBOX archive into individual RFC 5322 messages.
#[must_use]
pub fn split_mbox(raw: &str) -> Vec<String> {
    let mut messages = Vec::new();
    let mut current = String::new();
    for line in raw.lines() {
        if line.starts_with("From ") && !current.trim().is_empty() {
            messages.push(std::mem::take(&mut current));
            continue;
        }
        if line.starts_with("From ") && current.is_empty() {
            continue;
        }
        current.push_str(line);
        current.push_str("\r\n");
    }
    if !current.trim().is_empty() {
        messages.push(current);
    }
    messages
}

/// Imports an MBOX archive into `mailbox_id` (requires `FullAccess` scope).
pub async fn import_mbox(
    db: &dyn Database,
    store: &dyn ObjectStore,
    full_scope: &MailboxScope,
    mailbox_id: &str,
    mbox_text: &str,
    now_unix: i64,
) -> Result<usize> {
    if !full_scope.contains(mailbox_id) {
        return Err(ForgeError::Forbidden(
            "full_access permission required to import mbox".to_owned(),
        ));
    }
    let Some(mb) = db
        .query_one(
            "SELECT address FROM mailboxes WHERE id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("mailbox not found".to_owned()));
    };
    let address = mb.text("address")?;
    let queue = MemoryQueue::new();
    let mut imported = 0usize;

    for (idx, raw_msg) in split_mbox(mbox_text).into_iter().enumerate() {
        let job: InboundJob = ingest_raw_email(
            store,
            &queue,
            "mbox-import@local",
            &address,
            Bytes::from(raw_msg),
            now_unix + i64::try_from(idx).unwrap_or(0),
        )
        .await?;
        let _ = process_inbound_job(db, store, &job).await?;
        imported += 1;
    }

    Ok(imported)
}
