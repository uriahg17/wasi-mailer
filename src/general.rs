//! Persistent workspace policy and message size/attachment enforcement.

use serde::{Deserialize, Serialize};
use wasi_forge::db::{Database, SqlDialect, SqlValue};
use wasi_forge::error::{ForgeError, Result, ValidationErrors};
use wasi_forge::validation::{Validate, finish_validation};

/// Administrator-controlled defaults for all mailboxes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralSettings {
    /// Human-readable workspace name.
    pub workspace_name: String,
    /// Absolute public application URL.
    pub app_url: String,
    /// Registration mode: closed, invite, or open.
    pub signup_mode: String,
    /// Default number of days before trash cleanup.
    pub trash_retention_days: u32,
    /// Maximum raw inbound or assembled outbound message size in MiB.
    pub max_message_size_mb: u32,
    /// Extensions to store but never serve, without leading dots.
    pub blocked_attachment_extensions: Vec<String>,
    /// Default IANA timezone for new accounts.
    pub default_timezone: String,
    /// Optional contact URI included in VAPID assertions.
    #[serde(default)]
    pub vapid_subject: Option<String>,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            workspace_name: "WASI Mailer".to_owned(),
            app_url: "http://localhost:8787".to_owned(),
            signup_mode: "closed".to_owned(),
            trash_retention_days: 30,
            max_message_size_mb: 25,
            blocked_attachment_extensions: vec!["exe".to_owned(), "bat".to_owned()],
            default_timezone: "UTC".to_owned(),
            vapid_subject: None,
        }
    }
}

impl Validate for GeneralSettings {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if self.workspace_name.trim().is_empty() || self.workspace_name.len() > 80 {
            errors.add("workspace_name", "must be between 1 and 80 characters");
        }
        if !(self.app_url.starts_with("https://") || self.app_url.starts_with("http://"))
            || self.app_url.len() > 500
        {
            errors.add("app_url", "must be an HTTP or HTTPS URL");
        }
        if !matches!(self.signup_mode.as_str(), "closed" | "invite" | "open") {
            errors.add("signup_mode", "must be closed, invite, or open");
        }
        if self.trash_retention_days > 3650 {
            errors.add("trash_retention_days", "must be at most 3650 days");
        }
        if !(1..=100).contains(&self.max_message_size_mb) {
            errors.add("max_message_size_mb", "must be between 1 and 100 MB");
        }
        if self.blocked_attachment_extensions.len() > 64
            || self.blocked_attachment_extensions.iter().any(|ext| {
                ext.is_empty() || ext.len() > 15 || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        {
            errors.add(
                "blocked_attachment_extensions",
                "enter up to 64 file extensions",
            );
        }
        if self.default_timezone.trim().is_empty() || self.default_timezone.len() > 100 {
            errors.add("default_timezone", "must be a valid timezone name");
        }
        if self
            .vapid_subject
            .as_deref()
            .is_some_and(|subject| !is_valid_vapid_subject(subject))
        {
            errors.add("vapid_subject", "must be a mailto: or HTTPS contact URI");
        }
        finish_validation(errors)
    }
}

impl GeneralSettings {
    /// Normalizes file extensions before validation and persistence.
    pub fn normalized(mut self) -> Self {
        self.workspace_name = self.workspace_name.trim().to_owned();
        self.app_url = self.app_url.trim().trim_end_matches('/').to_owned();
        self.default_timezone = self.default_timezone.trim().to_owned();
        self.blocked_attachment_extensions = self
            .blocked_attachment_extensions
            .iter()
            .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .collect();
        self.vapid_subject = self
            .vapid_subject
            .map(|subject| subject.trim().to_owned())
            .filter(|subject| !subject.is_empty());
        self
    }

    /// Whether a filename has an extension blocked by workspace policy.
    pub fn blocks_filename(&self, filename: &str) -> bool {
        filename.rsplit_once('.').is_some_and(|(_, ext)| {
            self.blocked_attachment_extensions
                .iter()
                .any(|blocked| blocked.eq_ignore_ascii_case(ext))
        })
    }

    /// Maximum allowed message size in bytes.
    pub fn max_message_bytes(&self) -> usize {
        self.max_message_size_mb as usize * 1024 * 1024
    }
}

/// Whether a string is a usable RFC 8292 contact URI.
#[must_use]
pub fn is_valid_vapid_subject(subject: &str) -> bool {
    let subject = subject.trim();
    if subject.is_empty()
        || subject.len() > 500
        || subject.chars().any(char::is_control)
        || subject.chars().any(char::is_whitespace)
    {
        return false;
    }
    if let Some(address) = subject.strip_prefix("mailto:") {
        let mut parts = address.split('@');
        let Some(local) = parts.next() else {
            return false;
        };
        let Some(domain) = parts.next() else {
            return false;
        };
        return !local.is_empty()
            && !domain.is_empty()
            && parts.next().is_none()
            && local.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-')
            })
            && domain
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
            && !domain.starts_with('.')
            && !domain.ends_with('.');
    }
    subject.parse::<http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri.host().is_some_and(|host| !host.is_empty())
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
    })
}

/// Loads the persisted policy, falling back to secure workspace defaults.
pub async fn load_general(db: &dyn Database) -> Result<GeneralSettings> {
    let query = match db.dialect() {
        SqlDialect::Mysql => {
            "SELECT `value` AS setting_value FROM app_settings WHERE `key` = 'general'"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "SELECT value AS setting_value FROM app_settings WHERE key = 'general'"
        }
    };
    let Some(row) = db.query_one(query, &[]).await? else {
        return Ok(GeneralSettings::default());
    };
    serde_json::from_str(&row.text("setting_value")?)
        .map_err(|error| ForgeError::Internal(format!("parse general settings failed: {error}")))
}

/// Updates the workspace policy in the existing app_settings table.
pub async fn save_general(
    db: &dyn Database,
    settings: GeneralSettings,
    now: i64,
) -> Result<GeneralSettings> {
    let settings = settings.normalized();
    settings.validate()?;
    let json = serde_json::to_string(&settings).map_err(|error| {
        ForgeError::Internal(format!("serialize general settings failed: {error}"))
    })?;
    let query = match db.dialect() {
        SqlDialect::Mysql => {
            "INSERT INTO app_settings (`key`, `value`, updated_at) VALUES ('general', ?, ?)
             ON DUPLICATE KEY UPDATE `value` = VALUES(`value`), updated_at = VALUES(updated_at)"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('general', ?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at"
        }
    };
    let params = [SqlValue::from(json.as_str()), SqlValue::from(now)];
    db.execute(query, &params).await?;
    Ok(settings)
}
