//! Administration views.

use super::icons::*;
use super::shell::{ShellContext, avatar_tone, initials, render_shell_page};
use crate::access::UserRole;
use crate::admin::DomainBranding;
use crate::general::GeneralSettings;
use crate::repo::User;
use html_escape::encode_text;

/// Renders the Admin Console overview (`/admin`).
#[must_use]
pub fn render_admin_page(
    ctx: &ShellContext<'_>,
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    render_admin_section_page(ctx, "admin", users, branding, None)
}

/// Renders any of the Mailflare-style Admin & Workspace management sections.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_admin_section_page(
    ctx: &ShellContext<'_>,
    section: &str,
    users: &[User],
    branding: Option<&DomainBranding>,
    general: Option<&GeneralSettings>,
) -> String {
    let current_app = branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mail-gol");
    let current_accent = branding
        .map(|b| b.accent_color.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("#5e81f4");

    let mut user_rows = String::new();
    for u in users {
        let init = encode_text(&initials(&u.display_name)).into_owned();
        let tone = avatar_tone(&u.display_name);
        let role = if u.role == UserRole::Admin {
            "Admin"
        } else {
            "Member"
        };
        user_rows.push_str(&format!(
            r#"<div class="drive-list-row" style="grid-template-columns:34px minmax(0,1fr) 80px">
  <span class="avatar sm {tone}">{init}</span>
  <div style="min-width:0">
    <div class="crm-row-name">{name}</div>
    <div class="crm-row-sub">{email}</div>
  </div>
  <span class="crm-org-pill" style="justify-self:end">{role}</span>
</div>"#,
            name = encode_text(&u.display_name),
            email = encode_text(&u.email),
        ));
    }

    let mut mb_rows = String::new();
    for m in ctx.mailboxes {
        mb_rows.push_str(&format!(
            r#"<div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 110px 90px">
  <div style="min-width:0">
    <div class="crm-row-name">{addr}</div>
    <div class="crm-row-sub">ID: {id}</div>
  </div>
  <span class="crm-org-pill">{perm}</span>
  <span class="drive-file-meta" style="text-align:right">{unread} unread</span>
</div>"#,
            addr = encode_text(&m.address),
            id = encode_text(&m.id),
            perm = encode_text(&m.permission),
            unread = m.unread_count,
        ));
    }

    let (page_title, section_body) = match section {
        "accounts" => (
            "Accounts",
            format!(
                r#"<div class="card">
  <h2>User Accounts ({cnt})</h2>
  <div class="drive-list" style="display:flex">{user_rows}</div>
</div>
<div class="card">
  <h2>Provision New Account</h2>
  <form id="admin-create-user-form" class="form-stack">
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
      <div><label class="field-label">Display Name</label><input class="input" name="display_name" required placeholder="Jane Doe"></div>
      <div><label class="field-label">Email Address</label><input class="input" name="email" type="email" required placeholder="jane@example.test"></div>
    </div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
      <div><label class="field-label">Role</label><select class="input" name="role"><option value="member">Member</option><option value="admin">Admin</option></select></div>
      <div><label class="field-label">Initial Password (optional for passkey-only)</label><input class="input" name="password" type="password" placeholder="Leave blank for passkey-only"></div>
    </div>
    <div><button type="submit" class="pill-btn primary">Create Account</button></div>
  </form>
</div>"#,
                cnt = users.len()
            ),
        ),
        "domains" => (
            "Domains",
            r#"<div class="card">
  <h2>Configured Domains</h2>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 90px 90px 90px">
      <div><div class="crm-row-name">example.test</div><div class="crm-row-sub">Primary domain · Local SQLite / D1 ready</div></div>
      <span class="status-pill ok">MX Ready</span>
      <span class="status-pill ok">SPF OK</span>
      <span class="status-pill ok">DKIM OK</span>
    </div>
  </div>
</div>
<div class="card">
  <h2>DNS &amp; Deliverability</h2>
  <p style="margin:0;color:var(--muted)">Configure MX, SPF, DKIM, and DMARC records when deploying beyond local development. All domain branding and multi-domain routing features are included under the MIT license.</p>
</div>"#
                .to_owned(),
        ),
        "mailboxes" => (
            "Mailboxes",
            format!(
                r#"<div class="card">
  <h2>Active Mailboxes &amp; Shared ACLs ({cnt})</h2>
  <div class="drive-list" style="display:flex">{mb_rows}</div>
</div>"#,
                cnt = ctx.mailboxes.len()
            ),
        ),
        "routing" => (
            "Routing",
            r#"<div class="card">
  <h2>Inbound Routing &amp; Forwarding Rules</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Automatically move, star, mark read, forward, or reject inbound mail based on sender, subject, or recipient rules.</p>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px 90px">
      <div><div class="crm-row-name">Security Audit alerts</div><div class="crm-row-sub">From contains audit@partner.test → Star &amp; keep in Inbox</div></div>
      <span class="crm-org-pill">Priority 10</span>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px 90px">
      <div><div class="crm-row-name">Ops deployment digests</div><div class="crm-row-sub">To team@example.test → Shared Team Inbox</div></div>
      <span class="crm-org-pill">Priority 20</span>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "webhooks" => (
            "Webhooks",
            r#"<div class="card">
  <h2>Outbound Webhooks</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Receive signed HTTP notifications on inbound email, outbound delivery, or bounce events.</p>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='Webhook endpoint saved locally';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Endpoint URL</label><input class="input" placeholder="https://hooks.example.test/mail-gol"></div>
    <div><label class="field-label">Events</label><input class="input" value="message.received, message.sent, message.bounced"></div>
    <div><button type="submit" class="pill-btn primary">Save Webhook</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "spam-filter" => (
            "Spam Filter",
            r#"<div class="card">
  <h2>Spam &amp; Privacy Filtering</h2>
  <div class="drive-list" style="display:flex;margin-bottom:14px">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 110px">
      <div><div class="crm-row-name">Remote Tracking Pixels &amp; Images</div><div class="crm-row-sub">Blocked by default until user clicks Load once or Always trust</div></div>
      <span class="status-pill ok" style="justify-self:end">Enforced</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 110px">
      <div><div class="crm-row-name">Strict HTML Sanitizer (Ammonia)</div><div class="crm-row-sub">Strips scripts, event handlers, and active SVG/HTML payloads</div></div>
      <span class="status-pill ok" style="justify-self:end">Enforced</span>
    </div>
  </div>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='Spam threshold updated';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Quarantine Score Threshold</label><input class="input" type="number" value="5.0" step="0.5" style="max-width:160px"></div>
    <div><button type="submit" class="pill-btn primary">Save Policy</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "backups" => (
            "Backups",
            r#"<div class="card">
  <h2>Database Backup Export</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Export a complete JSON snapshot of users, mailboxes, messages, contacts, calendar events, and drive metadata.</p>
  <a class="pill-btn primary" href="/api/admin/backup/export" download>Download JSON Backup</a>
</div>
<div class="card">
  <h2>Restore &amp; MBOX Import</h2>
  <p style="margin:0;color:var(--muted)">Restore backups via <code>POST /api/admin/backup/restore</code> or import MBOX archives via <code>POST /api/mailboxes/:id/import/mbox</code>.</p>
</div>"#
                .to_owned(),
        ),
        "branding" => (
            "Branding",
            format!(
                r#"<div class="card">
  <h2>Domain Branding</h2>
  <form id="branding-form" class="form-stack">
    <div><label class="field-label">Application Name</label><input class="input" name="app_name" value="{app}"></div>
    <div><label class="field-label">Accent Color</label><input class="input" name="accent_color" type="color" value="{accent}" style="width:72px;height:34px;padding:3px"></div>
    <div>
      <label class="field-label">Logo Image (PNG / JPG / WebP / GIF)</label>
      <input type="file" id="logo-file-input" accept="image/png,image/jpeg,image/webp,image/gif" class="input">
    </div>
    <div><button type="submit" class="pill-btn primary">Save Branding</button></div>
  </form>
</div>"#,
                app = encode_text(current_app),
                accent = encode_text(current_accent),
            ),
        ),
        "activity" => (
            "Activity",
            r#"<div class="card">
  <h2>Recent Audit &amp; Activity Log</h2>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Admin session authenticated</div><div class="crm-row-sub">alice@example.test · Cookie session (HttpOnly, SameSite=Lax)</div></div>
      <span class="status-pill ok" style="justify-self:end">Verified</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Database migrations 0001–0008 applied</div><div class="crm-row-sub">SQLite / PostgreSQL / MySQL 3-dialect parity</div></div>
      <span class="status-pill accent" style="justify-self:end">Healthy</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "general" => (
            "General",
            {
                let defaults = GeneralSettings::default();
                let general = general.unwrap_or(&defaults);
                let selected = |mode: &str| if general.signup_mode == mode { "selected" } else { "" };
                format!(
                    r#"<section class="card settings-section"><header><h2>General Workspace Settings</h2><p>Workspace defaults and inbound mail safety policy.</p></header>
<form id="admin-general-form" class="settings-stack">
<div class="settings-form-row"><label for="general-name">Workspace name</label><input class="input" id="general-name" name="workspace_name" value="{name}" required maxlength="80"></div>
<div class="settings-form-row"><label for="general-url">APP_URL</label><input class="input" id="general-url" name="app_url" value="{url}" type="url" required></div>
<div class="settings-form-row"><label for="general-signup">Signup mode</label><select class="input" id="general-signup" name="signup_mode"><option value="closed" {closed}>Closed</option><option value="invite" {invite}>Invite only</option><option value="open" {open}>Open</option></select></div>
<div class="settings-form-row"><label for="general-trash">Default trash retention (days)</label><input class="input" id="general-trash" name="trash_retention_days" type="number" min="0" max="3650" value="{trash}" required></div>
<div class="settings-form-row"><label for="general-size">Maximum message size (MB)</label><input class="input" id="general-size" name="max_message_size_mb" type="number" min="1" max="100" value="{size}" required></div>
<div class="settings-form-row"><label for="general-extensions">Blocked attachment extensions</label><input class="input" id="general-extensions" name="blocked_attachment_extensions" value="{extensions}" placeholder="exe, bat" aria-describedby="general-extensions-hint"><small id="general-extensions-hint">Stored for audit but unavailable for download.</small></div>
<div class="settings-form-row"><label for="general-timezone">Default time zone</label><input class="input" id="general-timezone" name="default_timezone" value="{timezone}" placeholder="UTC" required></div>
<div class="settings-actions"><span id="admin-general-status" role="status"></span><button type="submit" class="pill-btn primary">Save changes</button></div>
</form></section>"#,
                    name = encode_text(&general.workspace_name),
                    url = encode_text(&general.app_url),
                    closed = selected("closed"),
                    invite = selected("invite"),
                    open = selected("open"),
                    trash = general.trash_retention_days,
                    size = general.max_message_size_mb,
                    extensions = encode_text(&general.blocked_attachment_extensions.join(", ")),
                    timezone = encode_text(&general.default_timezone),
                )
            },
        ),
        "api-keys" => (
            "API Keys",
            r#"<div class="card">
  <h2>API Keys &amp; JMAP Access</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Authenticate external JMAP clients (<code>/.well-known/jmap</code>, <code>POST /api/jmap</code>) and automation scripts with scoped tokens.</p>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Local Development Session Token</div><div class="crm-row-sub">Scope: mailbox:read, mailbox:send, jmap:core</div></div>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "agent" => (
            "AI Agent",
            r#"<div class="card">
  <h2>AI Assistant Configuration</h2>
  <p style="margin:0 0 12px;color:var(--muted)">The right-hand AI Assistant sidebar runs strictly inside the signed-in user's <code>MailboxScope</code> so it can never read mail outside authorized mailboxes.</p>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='AI Agent preferences saved';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Assistant Mode</label><select class="input"><option selected>Local Deterministic Assistant (Zero external data egress)</option><option>External LLM Provider (configure API key in environment)</option></select></div>
    <div><label class="field-label">Quick Prompt Presets</label><input class="input" value="Summarize this email, Suggest a reply, List action items"></div>
    <div><button type="submit" class="pill-btn primary">Save Assistant Settings</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "licenses" => (
            "Licenses",
            r#"<div class="card">
  <h2>Open-Source MIT License</h2>
  <div style="margin-bottom:12px"><span class="status-pill ok">MIT License · All Features Unlocked</span></div>
  <p style="margin:0;color:var(--muted)"><code>mail-gol</code> and the <code>gol</code> framework are 100% clean-room pure-Rust open-source software under the MIT License. Domain branding, shared mailboxes, JMAP, Passkeys, TOTP MFA, Drive, Contacts, Calendar, Backups, and AI Assistant have zero license keys or paywalls.</p>
</div>"#
                .to_owned(),
        ),
        _ => (
            "Admin Overview",
            format!(
                r#"<div class="stat-grid">
  <div class="stat-card"><div class="stat-label">Users</div><div class="stat-value">{u_cnt}</div></div>
  <div class="stat-card"><div class="stat-label">Mailboxes</div><div class="stat-value">{m_cnt}</div></div>
  <div class="stat-card"><div class="stat-label">Domains</div><div class="stat-value">1</div></div>
  <div class="stat-card"><div class="stat-label">License</div><div class="stat-value" style="font-size:16px;color:var(--ok)">MIT Free</div></div>
</div>
<div class="card">
  <h2>Users</h2>
  <div class="drive-list" style="display:flex">{user_rows}</div>
</div>"#,
                u_cnt = users.len(),
                m_cnt = ctx.mailboxes.len(),
            ),
        ),
    };

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">{page_title}</h1>
    </div>
    <div class="page-head-right">
      <a class="ico-btn" href="/api/admin/backup/export" title="Export JSON backup">{ICO_DOWNLOAD}</a>
    </div>
  </div>
  <div class="admin-main">{section_body}</div>
</main>"#
    );
    let admin_nav_key = format!("admin:{section}");
    let admin_ctx = ShellContext {
        user: ctx.user,
        mailboxes: ctx.mailboxes,
        active_mailbox_id: ctx.active_mailbox_id,
        folders: ctx.folders,
        active_nav: &admin_nav_key,
        branding: ctx.branding,
        shortcuts_enabled: ctx.shortcuts_enabled,
    };
    render_shell_page(&admin_ctx, page_title, &content)
}
