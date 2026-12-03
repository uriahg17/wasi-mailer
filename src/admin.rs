//! Admin user/mailbox management, shared-mailbox ACLs, domain branding, and forwarding rules.
//!
//! All capabilities are standard role/ACL-controlled features with no external license gates.

use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::{PASSKEY_ONLY_SENTINEL, generate_opaque_token, hash_password};
use wasi_forge::authz::{Decision, Policy, require};
use wasi_forge::db::{Database, SqlDialect, SqlValue};
use wasi_forge::error::{ForgeError, Result, ValidationErrors};
use wasi_forge::validation::{Validate, finish_validation, is_valid_email};

use crate::access::{MailboxPermission, MailboxScope, UserRole};
use crate::repo::{User, ensure_system_folders};

/// Minimum length accepted for account passwords.
pub const MIN_PASSWORD_LEN: usize = 12;

/// Fail-closed policy requiring `UserRole::Admin`.
pub struct AdminOnlyPolicy;

impl Policy<User, (), ()> for AdminOnlyPolicy {
    fn authorize(&self, actor: &User, _resource: &(), _action: &()) -> Decision {
        if actor.role == UserRole::Admin && !actor.disabled {
            Decision::Allow
        } else {
            Decision::Deny("admin role required".to_owned())
        }
    }
}

/// Request payload for creating a user and their primary mailbox.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CreateUserInput {
    /// User's primary email address.
    pub email: String,
    /// Display name.
    pub display_name: String,
    /// Optional initial password; if omitted, account is created as `!passkey-only`.
    #[serde(default)]
    pub password: Option<String>,
    /// Role (`"member"` or `"admin"`).
    #[serde(default = "default_role")]
    pub role: String,
    /// Domain ID that owns the created primary mailbox.
    pub domain_id: String,
}

fn default_role() -> String {
    "member".to_owned()
}

impl Validate for CreateUserInput {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if !is_valid_email(&self.email) {
            errors.add("email", "invalid email address");
        }
        if self.display_name.trim().is_empty() {
            errors.add("display_name", "display_name is required");
        }
        if self.role != "member" && self.role != "admin" {
            errors.add("role", "role must be `member` or `admin`");
        }
        if self.domain_id.trim().is_empty() {
            errors.add("domain_id", "domain_id is required");
        }
        if let Some(ref pw) = self.password
            && pw.len() < MIN_PASSWORD_LEN
        {
            errors.add("password", "password must be at least 12 characters");
        }
        finish_validation(errors)
    }
}

/// Result returned after creating a user and primary mailbox.
#[derive(Debug, Clone, Serialize)]
pub struct CreatedUser {
    /// Created user record.
    pub user: User,
    /// Primary mailbox ID provisioned for the user.
    pub mailbox_id: String,
}

/// Lists all users (admin only).
pub async fn list_users(db: &dyn Database, actor: &User) -> Result<Vec<User>> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    let rows = db
        .query(
            "SELECT id, email, display_name, role, disabled, is_primary FROM users
             WHERE deleted_at IS NULL ORDER BY created_at ASC, id ASC",
            &[],
        )
        .await?;
    let mut users = Vec::with_capacity(rows.len());
    for r in rows {
        let role_str = r.text("role")?;
        users.push(User {
            id: r.text("id")?,
            email: r.text("email")?,
            display_name: r.text("display_name")?,
            role: UserRole::parse(&role_str),
            disabled: r.bool("disabled")?,
            is_primary: r.bool("is_primary")?,
        });
    }
    Ok(users)
}

/// Creates a user, primary mailbox, default folders, and `full_access` grant (admin only).
pub async fn create_user_with_mailbox(
    db: &dyn Database,
    actor: &User,
    input: &CreateUserInput,
    now_unix: i64,
) -> Result<CreatedUser> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    input.validate()?;

    let email = input.email.trim().to_ascii_lowercase();
    let pw_hash = match input.password.as_deref() {
        Some(pw) => hash_password(pw, 10)?,
        None => PASSKEY_ONLY_SENTINEL.to_owned(),
    };

    let user_id = generate_opaque_token("usr")?;
    let mailbox_id = generate_opaque_token("mb")?;

    db.execute(
        "INSERT INTO users (id, email, display_name, password_hash, role, disabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(user_id.as_str()),
            SqlValue::from(email.as_str()),
            SqlValue::from(input.display_name.trim()),
            SqlValue::from(pw_hash.as_str()),
            SqlValue::from(input.role.as_str()),
            SqlValue::from(false),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    crate::booking::ensure_booking_slug(db, &user_id).await?;

    db.execute(
        "INSERT INTO mailboxes (id, domain_id, address, display_name, is_shared, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(mailbox_id.as_str()),
            SqlValue::from(input.domain_id.trim()),
            SqlValue::from(email.as_str()),
            SqlValue::from(input.display_name.trim()),
            SqlValue::from(false),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    db.execute(
        "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
         VALUES (?, ?, 'full_access', ?)",
        &[
            SqlValue::from(mailbox_id.as_str()),
            SqlValue::from(user_id.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    ensure_system_folders(db, &mailbox_id).await?;
    let settings = crate::general::load_general(db).await?;
    let preferences = crate::prefs::UserPreferences {
        time_zone: Some(settings.default_timezone),
        trash_retention_days: settings.trash_retention_days,
        onboarding_complete: false,
        ..crate::prefs::UserPreferences::default()
    };
    let prefs_json = serde_json::to_string(&preferences).map_err(|error| {
        ForgeError::Internal(format!("could not serialize preferences: {error}"))
    })?;
    db.execute(
        "INSERT INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)",
        &[
            SqlValue::from(user_id.as_str()),
            SqlValue::from(prefs_json.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(CreatedUser {
        user: User {
            id: user_id,
            email,
            display_name: input.display_name.trim().to_owned(),
            role: UserRole::parse(&input.role),
            disabled: false,
            is_primary: false,
        },
        mailbox_id,
    })
}

/// Request payload for granting or updating mailbox ACL permission.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GrantAccessInput {
    /// Target user ID.
    pub user_id: String,
    /// Permission level (`read_only`, `send_on_behalf`, `send_as`, `full_access`).
    pub permission: String,
}

/// Grants or updates a user's permission on `mailbox_id` (admin only).
pub async fn grant_mailbox_access(
    db: &dyn Database,
    actor: &User,
    mailbox_id: &str,
    input: &GrantAccessInput,
    now_unix: i64,
) -> Result<()> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    let Some(perm) = MailboxPermission::parse(&input.permission) else {
        let mut errors = ValidationErrors::new();
        errors.add(
            "permission",
            "must be read_only, send_on_behalf, send_as, or full_access",
        );
        return finish_validation(errors);
    };

    if db
        .query_one(
            "SELECT id FROM users WHERE id = ? AND deleted_at IS NULL",
            &[SqlValue::from(input.user_id.as_str())],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("active account not found".to_owned()));
    }
    if db
        .query_one(
            "SELECT id FROM mailboxes WHERE id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("mailbox not found".to_owned()));
    }

    let sql = match db.dialect() {
        SqlDialect::Mysql => {
            "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
             VALUES (?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE permission = VALUES(permission)"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(mailbox_id, user_id) DO UPDATE SET permission = excluded.permission"
        }
    };
    db.execute(
        sql,
        &[
            SqlValue::from(mailbox_id),
            SqlValue::from(input.user_id.as_str()),
            SqlValue::from(perm.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    let shared = db
        .query_one(
            "SELECT COUNT(*) AS count FROM mailbox_members WHERE mailbox_id = ?",
            &[SqlValue::from(mailbox_id)],
        )
        .await?
        .is_some_and(|row| row.i64("count").unwrap_or(0) > 1);
    db.execute(
        "UPDATE mailboxes SET is_shared = ? WHERE id = ?",
        &[SqlValue::from(shared), SqlValue::from(mailbox_id)],
    )
    .await?;
    Ok(())
}

/// Revokes a user's access to `mailbox_id` (admin only).
pub async fn revoke_mailbox_access(
    db: &dyn Database,
    actor: &User,
    mailbox_id: &str,
    user_id: &str,
) -> Result<bool> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    let deleted = db
        .execute(
            "DELETE FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?",
            &[SqlValue::from(mailbox_id), SqlValue::from(user_id)],
        )
        .await?;
    if deleted > 0 {
        let shared = db
            .query_one(
                "SELECT COUNT(*) AS count FROM mailbox_members WHERE mailbox_id = ?",
                &[SqlValue::from(mailbox_id)],
            )
            .await?
            .is_some_and(|row| row.i64("count").unwrap_or(0) > 1);
        db.execute(
            "UPDATE mailboxes SET is_shared = ? WHERE id = ?",
            &[SqlValue::from(shared), SqlValue::from(mailbox_id)],
        )
        .await?;
    }
    Ok(deleted > 0)
}

/// Domain branding settings (ordinary admin-controlled feature, no paid-tier gates).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainBranding {
    /// Domain ID.
    pub domain_id: String,
    /// Custom application display title.
    pub app_name: String,
    /// Optional logo URL.
    pub logo_url: Option<String>,
    /// Hex accent color (e.g. `#2563eb`).
    pub accent_color: String,
}

/// Request payload for updating domain branding.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BrandingInput {
    /// Application title.
    pub app_name: String,
    /// Optional logo URL.
    #[serde(default)]
    pub logo_url: Option<String>,
    /// Hex accent color.
    #[serde(default = "default_accent")]
    pub accent_color: String,
}

fn default_accent() -> String {
    "#2563eb".to_owned()
}

/// Updates branding for `domain_id` (admin only).
pub async fn upsert_domain_branding(
    db: &dyn Database,
    actor: &User,
    domain_id: &str,
    input: &BrandingInput,
    now_unix: i64,
) -> Result<DomainBranding> {
    require(&AdminOnlyPolicy, actor, &(), &())?;
    if input.app_name.trim().is_empty() {
        let mut errors = ValidationErrors::new();
        errors.add("app_name", "app_name is required");
        finish_validation(errors)?;
    }

    db.execute(
        "INSERT INTO domain_branding (domain_id, app_name, logo_url, accent_color, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(domain_id) DO UPDATE SET
            app_name = excluded.app_name,
            logo_url = excluded.logo_url,
            accent_color = excluded.accent_color,
            updated_at = excluded.updated_at",
        &[
            SqlValue::from(domain_id),
            SqlValue::from(input.app_name.trim()),
            SqlValue::from(input.logo_url.clone()),
            SqlValue::from(input.accent_color.trim()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(DomainBranding {
        domain_id: domain_id.to_owned(),
        app_name: input.app_name.trim().to_owned(),
        logo_url: input.logo_url.clone(),
        accent_color: input.accent_color.trim().to_owned(),
    })
}

/// Fetches branding for `domain_id` (returns default WASI Mailer branding if unset).
pub async fn get_domain_branding(db: &dyn Database, domain_id: &str) -> Result<DomainBranding> {
    if let Some(row) = db
        .query_one(
            "SELECT domain_id, app_name, logo_url, accent_color FROM domain_branding WHERE domain_id = ?",
            &[SqlValue::from(domain_id)],
        )
        .await?
    {
        return Ok(DomainBranding {
            domain_id: row.text("domain_id")?,
            app_name: row.text("app_name")?,
            logo_url: row.opt_text("logo_url")?,
            accent_color: row.text("accent_color")?,
        });
    }
    Ok(DomainBranding {
        domain_id: domain_id.to_owned(),
        app_name: "WASI Mailer".to_owned(),
        logo_url: None,
        accent_color: default_accent(),
    })
}

/// Returns the ID of the workspace's primary (oldest) domain, if any exists.
pub async fn primary_domain_id(db: &dyn Database) -> Result<Option<String>> {
    db.query_one(
        "SELECT id FROM domains ORDER BY created_at, id LIMIT 1",
        &[],
    )
    .await?
    .map(|row| row.text("id"))
    .transpose()
}

/// Fetches branding for the primary domain; `domain_id` is empty when no domain exists yet.
pub async fn get_workspace_branding(db: &dyn Database) -> Result<DomainBranding> {
    let domain_id = primary_domain_id(db).await?.unwrap_or_default();
    get_domain_branding(db, &domain_id).await
}

/// Forwarding rule record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForwardingRule {
    /// Rule ID.
    pub id: String,
    /// Owning mailbox ID.
    pub mailbox_id: String,
    /// Destination email address.
    pub forward_to: String,
    /// Whether to keep a copy in the mailbox.
    pub keep_copy: bool,
    /// Whether the rule is active.
    pub enabled: bool,
}

/// Request payload for creating a forwarding rule.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ForwardingInput {
    /// Destination email address.
    pub forward_to: String,
    /// Keep a local copy (defaults to `true`).
    #[serde(default = "default_true")]
    pub keep_copy: bool,
}

fn default_true() -> bool {
    true
}

/// Creates a forwarding rule for `mailbox_id` (requires `FullAccess` scope).
pub async fn create_forwarding_rule(
    db: &dyn Database,
    full_scope: &MailboxScope,
    mailbox_id: &str,
    input: &ForwardingInput,
    now_unix: i64,
) -> Result<ForwardingRule> {
    if !full_scope.contains(mailbox_id) {
        return Err(ForgeError::Forbidden(
            "full_access permission required to manage forwarding".to_owned(),
        ));
    }
    if !is_valid_email(&input.forward_to) {
        let mut errors = ValidationErrors::new();
        errors.add("forward_to", "invalid destination email address");
        finish_validation(errors)?;
    }

    let id = generate_opaque_token("fwd")?;
    let dest = input.forward_to.trim().to_ascii_lowercase();
    db.execute(
        "INSERT INTO forwarding_rules (id, mailbox_id, forward_to, keep_copy, enabled, created_at)
         VALUES (?, ?, ?, ?, 1, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(mailbox_id),
            SqlValue::from(dest.as_str()),
            SqlValue::from(input.keep_copy),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(ForwardingRule {
        id,
        mailbox_id: mailbox_id.to_owned(),
        forward_to: dest,
        keep_copy: input.keep_copy,
        enabled: true,
    })
}

/// Lists forwarding rules for `mailbox_id` (requires `FullAccess` scope).
pub async fn list_forwarding_rules(
    db: &dyn Database,
    full_scope: &MailboxScope,
    mailbox_id: &str,
) -> Result<Vec<ForwardingRule>> {
    if !full_scope.contains(mailbox_id) {
        return Err(ForgeError::Forbidden(
            "full_access permission required to view forwarding".to_owned(),
        ));
    }
    let rows = db
        .query(
            "SELECT id, mailbox_id, forward_to, keep_copy, enabled
             FROM forwarding_rules
             WHERE mailbox_id = ?
             ORDER BY created_at ASC, id ASC",
            &[SqlValue::from(mailbox_id)],
        )
        .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for r in rows {
        rules.push(ForwardingRule {
            id: r.text("id")?,
            mailbox_id: r.text("mailbox_id")?,
            forward_to: r.text("forward_to")?,
            keep_copy: r.bool("keep_copy")?,
            enabled: r.bool("enabled")?,
        });
    }
    Ok(rules)
}

/// Deletes a forwarding rule if it belongs to a mailbox in `full_scope`.
pub async fn delete_forwarding_rule(
    db: &dyn Database,
    full_scope: &MailboxScope,
    rule_id: &str,
) -> Result<bool> {
    if full_scope.mailbox_ids().is_empty() {
        return Ok(false);
    }
    let placeholders = std::iter::repeat_n("?", full_scope.mailbox_ids().len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql =
        format!("DELETE FROM forwarding_rules WHERE id = ? AND mailbox_id IN ({placeholders})");
    let mut params = Vec::with_capacity(full_scope.mailbox_ids().len() + 1);
    params.push(SqlValue::from(rule_id));
    for id in full_scope.mailbox_ids() {
        params.push(SqlValue::from(id.as_str()));
    }
    let deleted = db.execute(&sql, &params).await?;
    Ok(deleted > 0)
}
