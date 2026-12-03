//! Mailbox access-control lattice and role authorization.

use serde::{Deserialize, Serialize};
use wasi_forge::authz::{Decision, Policy};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};

/// Application user role (no paid-tier or license gates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    /// Standard mailbox user.
    Member,
    /// Server administrator.
    Admin,
}

impl UserRole {
    /// Parses a stored role string, failing closed to `Member`.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "admin" => Self::Admin,
            _ => Self::Member,
        }
    }
}

/// Ordered mailbox permission lattice (`ReadOnly < SendOnBehalf < SendAs < FullAccess`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxPermission {
    /// Can read folders, messages, and attachments.
    ReadOnly = 1,
    /// Can read and send on behalf of the mailbox.
    SendOnBehalf = 2,
    /// Can read and send directly as the mailbox.
    SendAs = 3,
    /// Full control over mailbox, folders, messages, and members.
    FullAccess = 4,
}

impl MailboxPermission {
    /// Parses a stored permission string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read_only" => Some(Self::ReadOnly),
            "send_on_behalf" => Some(Self::SendOnBehalf),
            "send_as" => Some(Self::SendAs),
            "full_access" => Some(Self::FullAccess),
            _ => None,
        }
    }

    /// Returns `true` if `self` meets or exceeds `required`.
    #[must_use]
    pub const fn satisfies(self, required: Self) -> bool {
        (self as u8) >= (required as u8)
    }

    /// Canonical database string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::SendOnBehalf => "send_on_behalf",
            Self::SendAs => "send_as",
            Self::FullAccess => "full_access",
        }
    }
}

/// Validated set of mailbox IDs accessible to a user at a minimum [`MailboxPermission`].
///
/// Repository queries require a `&MailboxScope` so unscoped message/attachment queries
/// are prevented at compile time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxScope {
    user_id: String,
    mailbox_ids: Vec<String>,
}

impl MailboxScope {
    /// Returns the authenticated user ID for this scope.
    #[must_use]
    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// Returns the accessible mailbox IDs.
    #[must_use]
    pub fn mailbox_ids(&self) -> &[String] {
        &self.mailbox_ids
    }

    /// Returns `true` if `mailbox_id` is within this scope.
    #[must_use]
    pub fn contains(&self, mailbox_id: &str) -> bool {
        self.mailbox_ids.iter().any(|id| id == mailbox_id)
    }
}

/// Resolves all mailboxes accessible to `user_id` with at least `min_permission`.
pub async fn resolve_mailbox_scope(
    db: &dyn Database,
    user_id: &str,
    min_permission: MailboxPermission,
) -> Result<MailboxScope> {
    let rows = db
        .query(
            "SELECT mailbox_id, permission FROM mailbox_members WHERE user_id = ? ORDER BY mailbox_id ASC",
            &[SqlValue::from(user_id)],
        )
        .await?;

    let mut mailbox_ids = Vec::new();
    for row in rows {
        let perm_raw = row.text("permission")?;
        if let Some(perm) = MailboxPermission::parse(&perm_raw)
            && perm.satisfies(min_permission)
        {
            mailbox_ids.push(row.text("mailbox_id")?);
        }
    }

    Ok(MailboxScope {
        user_id: user_id.to_owned(),
        mailbox_ids,
    })
}

/// Fail-closed policy requiring administrator role.
#[derive(Debug, Default, Clone, Copy)]
pub struct AdminPolicy;

impl Policy<UserRole, (), ()> for AdminPolicy {
    fn authorize(&self, actor: &UserRole, _resource: &(), _action: &()) -> Decision {
        match actor {
            UserRole::Admin => Decision::Allow,
            UserRole::Member => Decision::Deny("admin privileges required".to_owned()),
        }
    }
}

/// Enforces that `role` is [`UserRole::Admin`].
pub fn require_admin(role: UserRole) -> Result<()> {
    wasi_forge::authz::require(&AdminPolicy, &role, &(), &())
}

/// Enforces that `scope` contains `mailbox_id`, otherwise returns `403 Forbidden`.
pub fn require_mailbox_in_scope(scope: &MailboxScope, mailbox_id: &str) -> Result<()> {
    if scope.contains(mailbox_id) {
        Ok(())
    } else {
        Err(ForgeError::Forbidden("mailbox access denied".to_owned()))
    }
}
