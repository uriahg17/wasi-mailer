//! Server-rendered HTML views for WASI Mailer.

use crate::admin::DomainBranding;
use crate::repo::{FolderSummary, MailboxSummary, User};

/// Server-rendered administration views.
pub mod admin;
pub mod booking;
/// Server-rendered calendar views.
pub mod calendar;
/// Shared settings and form components.
pub mod components;
/// Server-rendered composition views.
pub mod compose;
/// Server-rendered contact views.
pub mod contacts;
/// Server-rendered drive views.
pub mod drive;
/// SVG icons shared by the views.
pub mod icons;
/// Server-rendered mail views.
pub mod mail;
/// Server-rendered preference views.
pub mod settings;
/// Shared application-shell views.
pub mod shell;

pub use admin::{
    render_account_detail_page, render_admin_mailbox_detail_page, render_admin_page,
    render_admin_section_page,
};
pub use calendar::render_calendar_page;
pub use compose::{ComposeAlias, ComposePrefill, render_compose_page};
pub use contacts::render_contacts_page;
pub use drive::render_drive_page;
pub use mail::{render_inbox_page, render_message_page, render_search_page};
pub use settings::{render_mailbox_detail_page, render_settings_page};
pub use shell::{
    render_forgot_password_page, render_login_page, render_onboarding_page, render_register_page,
    render_registration_closed_page, render_reset_password_page, render_setup_domain_page,
    render_setup_page, render_setup_page_with_values, render_setup_system_page,
};

/// Context shared across authenticated workspace pages.
pub struct ShellContext<'a> {
    /// Authenticated user.
    pub user: &'a User,
    /// Accessible mailboxes for Account Switcher.
    pub mailboxes: &'a [MailboxSummary],
    /// Folders for the active scope.
    pub folders: &'a [FolderSummary],
    /// Active mailbox filter (`None` = All Mailboxes unified view).
    pub active_mailbox_id: Option<&'a str>,
    /// Active navigation key (`inbox`, `sent`, `drafts`, `archive`, `trash`, `contacts`, `calendar`, `drive`, `admin`, `settings`, `search`).
    pub active_nav: &'a str,
    /// Optional domain branding override.
    pub branding: Option<&'a DomainBranding>,
    /// Whether keyboard shortcuts should be active for the rendered page.
    pub shortcuts_enabled: bool,
}

/// Formats byte counts cleanly (`61 B`, `14.2 KB`, `3.1 MB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_048_576 {
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}
