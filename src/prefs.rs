//! User-scoped interface preferences with forward-compatible JSON storage.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasi_forge::db::{Database, SqlDialect, SqlValue};
use wasi_forge::error::{ForgeError, Result};

/// Persisted presentation and behavior preferences for one user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPreferences {
    /// Color theme selection.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Density selection.
    #[serde(default = "default_density")]
    pub density: String,
    /// Whether keyboard shortcuts are enabled.
    #[serde(default = "default_shortcuts_enabled")]
    pub shortcuts_enabled: bool,
    /// Whether messages are grouped into conversations.
    #[serde(default)]
    pub conversation_view: bool,
    /// Reading pane placement.
    #[serde(default = "default_reading_layout")]
    pub reading_layout: String,
    /// Whether newest messages appear first.
    #[serde(default = "default_latest_first")]
    pub latest_first: bool,
    /// Remote image loading policy.
    #[serde(default = "default_remote_content")]
    pub remote_content: String,
    /// Whether open tracking is enabled by default.
    #[serde(default)]
    pub track_opens_default: bool,
    /// Whether desktop notifications are enabled.
    #[serde(default)]
    pub notifications_enabled: bool,
    /// Undo-send delay in seconds.
    #[serde(default = "default_undo_send_seconds")]
    pub undo_send_seconds: u32,
    /// Automatic trash retention in days; zero means never.
    #[serde(default = "default_trash_retention_days")]
    pub trash_retention_days: u32,
    /// Optional IANA time-zone name.
    #[serde(default)]
    pub time_zone: Option<String>,
    /// Whether the user has completed first-login onboarding.
    #[serde(default = "default_onboarding_complete")]
    pub onboarding_complete: bool,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            density: default_density(),
            shortcuts_enabled: default_shortcuts_enabled(),
            conversation_view: false,
            reading_layout: default_reading_layout(),
            latest_first: default_latest_first(),
            remote_content: default_remote_content(),
            track_opens_default: false,
            notifications_enabled: false,
            undo_send_seconds: default_undo_send_seconds(),
            trash_retention_days: default_trash_retention_days(),
            time_zone: None,
            onboarding_complete: default_onboarding_complete(),
        }
    }
}

fn default_theme() -> String {
    "system".to_owned()
}

fn default_density() -> String {
    "comfortable".to_owned()
}

fn default_shortcuts_enabled() -> bool {
    true
}

fn default_reading_layout() -> String {
    "split".to_owned()
}

fn default_latest_first() -> bool {
    true
}

fn default_remote_content() -> String {
    "ask".to_owned()
}

fn default_undo_send_seconds() -> u32 {
    10
}

fn default_trash_retention_days() -> u32 {
    30
}

fn default_onboarding_complete() -> bool {
    true
}

/// Loads preferences for `user_id`, returning defaults when no row exists.
pub async fn get_prefs(db: &dyn Database, user_id: &str) -> Result<UserPreferences> {
    let Some(row) = db
        .query_one(
            "SELECT prefs_json FROM user_preferences WHERE user_id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
    else {
        return Ok(UserPreferences::default());
    };
    let serialized = row.text("prefs_json")?;
    serde_json::from_str(&serialized).map_err(|error| {
        ForgeError::Internal(format!("stored user preferences are invalid: {error}"))
    })
}

/// Applies a JSON merge patch and stores the resulting preferences for `user_id`.
pub async fn put_prefs(
    db: &dyn Database,
    user_id: &str,
    patch: Value,
    now: i64,
) -> Result<UserPreferences> {
    let current = get_prefs(db, user_id).await?;
    let mut merged = serde_json::to_value(current).map_err(|error| {
        ForgeError::Internal(format!("could not serialize preferences: {error}"))
    })?;
    merge_patch(&mut merged, patch);
    let preferences: UserPreferences = serde_json::from_value(merged)
        .map_err(|error| ForgeError::BadRequest(format!("invalid preference patch: {error}")))?;
    let serialized = serde_json::to_string(&preferences).map_err(|error| {
        ForgeError::Internal(format!("could not serialize preferences: {error}"))
    })?;
    let sql = match db.dialect() {
        SqlDialect::Mysql => {
            "INSERT INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)
             ON DUPLICATE KEY UPDATE prefs_json = VALUES(prefs_json), updated_at = VALUES(updated_at)"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "INSERT INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(user_id) DO UPDATE SET prefs_json = excluded.prefs_json, updated_at = excluded.updated_at"
        }
    };
    db.execute(
        sql,
        &[
            SqlValue::from(user_id),
            SqlValue::from(serialized),
            SqlValue::from(now),
        ],
    )
    .await?;
    Ok(preferences)
}

fn merge_patch(target: &mut Value, patch: Value) {
    let Value::Object(patch) = patch else {
        *target = patch;
        return;
    };
    let Value::Object(target) = target else {
        *target = Value::Object(patch);
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            target.remove(&key);
        } else if value.is_object() {
            merge_patch(target.entry(key).or_insert(Value::Null), value);
        } else {
            target.insert(key, value);
        }
    }
}
