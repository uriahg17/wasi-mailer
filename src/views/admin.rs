//! Administration views.

use super::icons::*;
use super::shell::{ShellContext, render_shell_page};
use crate::access::UserRole;
use crate::admin::DomainBranding;
use crate::general::GeneralSettings;
use crate::repo::User;
use html_escape::{encode_double_quoted_attribute, encode_text};

/// Counts and health summaries rendered on the administrator overview.
#[derive(Debug, Clone, Default)]
pub struct AdminOverviewData {
    /// Number of accounts.
    pub users: usize,
    /// Number of mailboxes.
    pub mailboxes: usize,
    /// Number of domains.
    pub domains: usize,
    /// Number of messages.
    pub messages: usize,
    /// Approximate stored bytes from drive objects and attachments.
    pub storage_bytes: i64,
    /// Database dialect label.
    pub database: String,
    /// Object-store health summary.
    pub storage_health: String,
    /// Queue health summary.
    pub queue_health: String,
    /// Domain name and mail transport status.
    pub domain_transports: Vec<(String, String)>,
    /// Pending migration version and name.
    pub pending_migrations: Vec<(String, String)>,
    /// Whether applying pending migrations is supported by this runtime.
    pub migration_apply_available: bool,
    /// Recent audit action, target, and timestamp.
    pub recent_audit: Vec<(String, String, i64)>,
}

/// Renders the Admin Console overview (`/admin`).
#[must_use]
pub fn render_admin_page(
    ctx: &ShellContext<'_>,
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    render_admin_section_page(ctx, "admin", users, branding, None, None)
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
    overview: Option<&AdminOverviewData>,
) -> String {
    let current_app = branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("WASI Mailer");
    let current_accent = branding
        .map(|b| b.accent_color.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("#5e81f4");

    let mut user_rows = String::new();
    let mut account_options = String::new();
    for user in users {
        account_options.push_str(&format!(
            r#"<option value="{id}">{name} · {email}</option>"#,
            id = encode_text(&user.id),
            name = encode_text(&user.display_name),
            email = encode_text(&user.email),
        ));
    }
    for u in users {
        let role = if u.role == UserRole::Admin {
            "Admin"
        } else {
            "Member"
        };
        let status = if u.disabled { "Disabled" } else { "Enabled" };
        let initials = u
            .display_name
            .split_whitespace()
            .filter_map(|part| part.chars().next())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect::<String>();
        let primary = if u.is_primary {
            r#"<span class="admin-account-pill primary-account">Primary</span>"#
        } else {
            ""
        };
        user_rows.push_str(&format!(
            r#"<tr><td><a class="admin-account-identity" href="/accounts/{id}"><span class="admin-account-avatar">{initials}</span><span class="admin-account-copy"><span class="admin-account-name"><strong>{name}</strong>{primary}</span><small>{email}</small></span></a></td><td><span class="admin-account-pill">{role}</span></td><td><span class="admin-account-pill {status_class}">{status}</span></td></tr>"#,
            id = encode_text(&u.id),
            initials = encode_text(&initials),
            name = encode_text(&u.display_name),
            email = encode_text(&u.email),
            status_class = status.to_ascii_lowercase(),
            primary = primary,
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
                r#"<section class="settings-section admin-accounts">
  <header class="admin-accounts-heading">
    <div><h2>Accounts <span id="admin-account-count">{cnt}</span></h2></div>
    <div class="admin-account-actions"><button class="pill-btn primary" id="admin-account-new" type="button">New account</button><button class="pill-btn" id="admin-account-invite" type="button">Invite</button></div>
  </header>
  <div class="admin-account-toolbar">
    <label class="admin-account-search"><svg aria-hidden="true" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"></circle><path d="m16 16 4 4"></path></svg><span class="sr-only">Search accounts</span><input class="input" id="admin-account-search" placeholder="Search by name or email" aria-label="Search accounts"></label>
    <select class="input" id="admin-account-role" aria-label="Filter by role"><option value="">All roles</option><option value="admin">Admins</option><option value="member">Members</option></select>
    <select class="input" id="admin-account-status" aria-label="Filter by status"><option value="">All status</option><option value="enabled">Enabled</option><option value="disabled">Disabled</option><option value="deleted">Deleted</option></select>
    <div class="settings-segmented" id="admin-account-views" role="group" aria-label="Account view"><button type="button" data-account-view="list" aria-label="List view" title="List"><svg aria-hidden="true" viewBox="0 0 24 24"><path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01"></path></svg></button><button type="button" data-account-view="table" aria-label="Table view" title="Table" aria-pressed="true"><svg aria-hidden="true" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"></rect><path d="M3 10h18M9 10v10"></path></svg></button><button type="button" data-account-view="cards" aria-label="Cards view" title="Cards"><svg aria-hidden="true" viewBox="0 0 24 24"><rect x="3" y="3" width="8" height="8" rx="1"></rect><rect x="13" y="3" width="8" height="8" rx="1"></rect><rect x="3" y="13" width="8" height="8" rx="1"></rect><rect x="13" y="13" width="8" height="8" rx="1"></rect></svg></button></div>
  </div>
  <div id="admin-account-list" class="admin-account-results"><table class="admin-account-table"><thead><tr><th>Name</th><th>Role</th><th>Status</th></tr></thead><tbody>{user_rows}</tbody></table></div>
  <div id="admin-account-empty" class="settings-empty" hidden>No accounts match these filters. <button class="pill-btn" type="button" data-account-clear>Clear filters</button></div>
</section>
<section id="admin-pending-invites" class="settings-section" hidden><h2>Pending invites</h2><div id="admin-pending-invite-list"></div></section>
<dialog class="app-modal" id="admin-create-user-modal"><form id="admin-create-user-form">
  <header class="app-modal-header"><h2>New account</h2><button class="ico-btn sm" type="button" data-modal-close aria-label="Close" title="Close"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 6 12 12M18 6 6 18"></path></svg></button></header>
  <div class="app-modal-body"><input type="hidden" name="domain_id" value="__PRIMARY_DOMAIN_ID__"><label>Display name<input class="input" name="display_name" required></label><label>Email<input class="input" name="email" type="email" required></label><label>Role<select class="input" name="role"><option value="member">Member</option><option value="admin">Admin</option></select></label><label>Initial password<input class="input" name="password" type="password" autocomplete="new-password"><small>Leave blank for passkey-only sign-in</small></label><p class="admin-modal-error" role="alert" hidden></p></div>
  <footer><button class="pill-btn" type="button" data-modal-close>Cancel</button><button class="pill-btn primary" type="submit">Create account</button></footer>
</form></dialog>
<dialog class="app-modal" id="admin-invite-modal"><form id="admin-invite-form">
  <header class="app-modal-header"><h2>Invite someone</h2><button class="ico-btn sm" type="button" data-modal-close aria-label="Close" title="Close"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 6 12 12M18 6 6 18"></path></svg></button></header>
  <div class="app-modal-body"><label>Email restriction (optional)<input class="input" name="email" type="email"></label><label>Expires in<select class="input" name="expires_in_days"><option value="1">1 day</option><option value="7" selected>7 days</option><option value="30">30 days</option></select></label><div class="admin-invite-link" hidden><label>Invite link<input class="input" readonly data-invite-link></label><p>This link is shown once.</p><button class="pill-btn" type="button" data-copy-invite>Copy</button></div><p class="admin-modal-error" role="alert" hidden></p></div>
  <footer><button class="pill-btn" type="button" data-modal-close>Cancel</button><button class="pill-btn primary" type="submit">Create invite</button></footer>
</form></dialog>"#,
                cnt = users.len()
            ),
        ),
        "domains" => (
            "Domains",
            r#"<section class="card settings-section admin-domains-app" id="admin-domains-app">
  <header class="section-heading" id="admin-domain-list-header"><div><h2>Domains</h2><p>Manage sending and receiving providers, credentials and DNS health.</p></div><button class="pill-btn primary" id="admin-domain-add" type="button">Add domain</button></header>
  <div id="admin-domain-list" class="settings-list"><p class="settings-empty">Loading domains…</p></div>
  <section id="admin-domain-detail" class="domain-detail" hidden></section>
</section>
<dialog id="admin-domain-wizard" class="card domain-dialog"><form method="dialog" id="admin-domain-wizard-form">
  <header class="section-heading"><div><h2>Add domain</h2><p id="admin-domain-step-label">Step 1 of 6 · Domain</p></div><button class="pill-btn" value="cancel" aria-label="Close">×</button></header>
  <div class="domain-step" data-domain-step="1"><label class="settings-form-row">Domain name<input class="input" name="name" required placeholder="example.com"></label><label class="settings-form-row">DNS mode<select class="input" name="dns_mode"><option value="manual">Manual DNS</option><option value="cloudflare">Cloudflare-managed</option></select></label></div>
  <div class="domain-step" data-domain-step="2" hidden><label class="settings-form-row">Receiving provider<select class="input" name="receiving_provider"><option value="none">None</option><option value="memory">Memory (local testing)</option><option value="cloudflare">Cloudflare</option><option value="resend">Resend</option><option value="ses">Amazon SES</option><option value="smtp">SMTP</option></select></label><p>Inbound MX records are displayed for review; provider switching never changes DNS.</p><div data-inbound-webhook></div></div>
  <div class="domain-step" data-domain-step="3" hidden><label class="settings-form-row">Sending provider<select class="input" name="sending_provider"><option value="none">None</option><option value="memory">Memory (local testing)</option><option value="cloudflare">Cloudflare</option><option value="resend">Resend</option><option value="ses">Amazon SES</option><option value="smtp">SMTP</option></select></label></div>
  <div class="domain-step" data-domain-step="4" hidden><h3>Provider credentials</h3><p>Secrets are encrypted and masked after saving. Leave fields blank to keep saved credentials.</p><div data-wizard-credential-forms></div></div>
  <div class="domain-step" data-domain-step="5" hidden><h3>DNS records</h3><div class="domain-dns-table" data-wizard-dns></div></div>
  <div class="domain-step" data-domain-step="6" hidden><h3>Verify domain</h3><p data-wizard-verify>DNS records are checked through Cloudflare DNS-over-HTTPS.</p><button class="pill-btn" type="button" data-domain-verify>Run verification</button></div>
  <div class="settings-actions"><button class="pill-btn" type="button" data-domain-prev>Back</button><span></span><button class="pill-btn primary" type="button" data-domain-next>Continue</button></div>
</form></dialog>
<dialog id="admin-mx-conflict-dialog" class="card domain-dialog"><form method="dialog"><h2>MX_CONFLICT</h2><p id="admin-mx-conflict-copy">The selected receiving provider differs from the current MX owner. Confirm only after reviewing the DNS change plan.</p><div class="settings-actions"><button class="pill-btn" value="cancel">Cancel</button><button class="pill-btn primary" value="confirm">I understand — continue</button></div></form></dialog>"#
                .to_owned(),
        ),
    "mailboxes" => (
            "Mailboxes",
            format!(
                r#"<section class="card settings-section">
  <header><h2>Mailboxes</h2><p>Create and manage addresses, aliases, catch-all delivery and sharing.</p></header>
  <form id="admin-mailbox-create-form" class="settings-inline">
    <input class="input" name="local_part" placeholder="address local part" aria-label="Mailbox local part" required>
    <input type="hidden" name="domain_id" value="__PRIMARY_DOMAIN_ID__">
    <select class="input" name="owner_id" aria-label="Mailbox owner" required>{account_options}</select>
    <input class="input" name="display_name" placeholder="Display name" required aria-label="Display name">
    <button class="pill-btn primary" type="submit">Create mailbox</button>
  </form>
  <div id="admin-mailbox-list" class="settings-list"><p class="settings-empty">Loading mailboxes…</p></div>
</section>"#,
                account_options = account_options,
            ),
        ),
        "routing" => (
            "Routing",
            r#"<section class="card settings-section">
  <header><h2>Domain routing</h2><p>Reject rules run first, followed by exact mailbox and alias delivery, then fallback catch-all or forwarding.</p></header>
  <form id="admin-routing-rule-form" class="settings-stack">
    <input type="hidden" name="domain_id" value="__PRIMARY_DOMAIN_ID__">
    <div class="field-grid">
      <label>Phase<select class="input" name="phase"><option value="reject">Reject</option><option value="fallback">Fallback</option></select></label>
      <label>Match on<select class="input" name="match_field"><option value="recipient">Recipient</option><option value="sender">Sender</option></select></label>
      <label>Pattern<input class="input" name="match_value" placeholder="*@example.test" required></label>
      <label>Action<select class="input" name="action"><option value="reject">Reject</option><option value="store">Store in mailbox</option><option value="forward">Forward</option></select></label>
      <label data-routing-field="forward">Forward to<input class="input" name="action_value" type="email" placeholder="name@example.com"></label>
      <label data-routing-field="store">Mailbox<select class="input" name="mailbox_id"><option value="">Choose a mailbox</option></select></label>
      <label>Priority<input class="input" name="priority" type="number" value="100" min="0"><small>Higher runs first.</small></label>
    </div>
    <div class="settings-actions"><button class="pill-btn primary" type="submit">Add routing rule</button></div>
  </form>
  <div id="admin-routing-rule-list" class="settings-list"><p class="settings-empty">Loading routing rules…</p></div>
</section>
<section class="card settings-section"><header><h2>Test an address</h2><p>Preview the same ordered phases used for inbound delivery.</p></header>
  <form id="admin-routing-test-form" class="settings-inline"><input class="input" name="from" type="email" placeholder="sender@outside.test" aria-label="Sender address" required><input class="input" name="to" type="email" placeholder="recipient@example.test" aria-label="Recipient address" required><button class="pill-btn" type="submit">Test routing</button></form>
  <pre id="admin-routing-test-result" class="settings-list" aria-live="polite"></pre>
</section>"#
                .to_owned(),
        ),
        "webhooks" => (
            "Webhooks",
            r#"<section class="card settings-section"><header><h2>Add endpoint</h2><p>HTTPS is required except for localhost development. The signing secret is shown only once.</p></header>
  <form id="admin-webhook-form" class="settings-stack">
    <div class="settings-form-row"><label for="webhook-name">Name</label><input class="input" id="webhook-name" name="name" required maxlength="120" placeholder="Production notifications"></div>
    <div class="settings-form-row"><label for="webhook-url">Endpoint URL</label><input class="input" id="webhook-url" name="target_url" type="url" required placeholder="https://hooks.example.test/mailer"></div>
    <fieldset class="settings-stack settings-fieldset"><legend>Events</legend>
      <label><input type="checkbox" name="event" value="message.received" checked> Message received</label>
      <label><input type="checkbox" name="event" value="message.sent" checked> Message sent</label>
      <label><input type="checkbox" name="event" value="message.bounced"> Message bounced</label>
      <label><input type="checkbox" name="event" value="mailbox.created"> Mailbox created</label>
      <label><input type="checkbox" name="event" value="account.created"> Account created</label>
    </fieldset>
    <div><button class="pill-btn primary" type="submit">Create webhook</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Endpoints</h2><p>Signed requests use HMAC-SHA256 and a ten-second timeout.</p></header><div id="admin-webhook-list" class="settings-list"><p class="settings-empty">Loading endpoints…</p></div></section>
<aside id="admin-webhook-drawer" class="card settings-section" hidden aria-label="Webhook deliveries"><div class="section-heading"><h2>Recent deliveries</h2><button class="pill-btn" id="admin-webhook-drawer-close" type="button">Close</button></div><div id="admin-webhook-deliveries" class="settings-list"></div></aside>
<dialog id="webhook-secret-dialog" class="card" style="width:min(520px,calc(100vw - 32px));border:1px solid var(--border);border-radius:16px;background:var(--panel);color:var(--text)"><form method="dialog"><h2>Webhook created</h2><p>Copy this signing secret now. It will not be shown again.</p><code id="webhook-secret-value"></code><div class="settings-actions"><button class="pill-btn" type="button" id="webhook-secret-copy">Copy secret</button><button class="pill-btn primary" type="submit">Done</button></div></form></dialog>"#
                .to_owned(),
        ),
        "spam-filter" => (
            "Spam Filter",
            r#"<section class="card settings-section">
  <header><h2>Spam scoring policy</h2><p>Messages at or above the threshold are filed in Spam. Allow-list entries always win over block-list entries.</p></header>
  <form id="admin-spam-settings-form" class="settings-stack">
    <div class="settings-form-row"><label for="spam-threshold">Spam threshold</label><input class="input" id="spam-threshold" name="threshold" type="number" min="0" max="100" step="0.5" value="5"></div>
    <div class="settings-form-row"><label for="spam-reject">Reject threshold (optional)</label><input class="input" id="spam-reject" name="reject_threshold" type="number" min="0" max="1000" step="0.5" placeholder="Off"></div>
    <fieldset class="settings-stack settings-fieldset"><legend>Analyzers</legend>
      <div class="settings-form-row settings-toggle-row"><div><label id="analyzer-auth-label" for="analyzer-auth">SPF / DKIM / DMARC results</label><p>Score messages using authentication results.</p></div><label class="toggle"><input id="analyzer-auth" type="checkbox" name="analyzer_auth_results" checked role="switch" aria-labelledby="analyzer-auth-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
      <div class="settings-form-row settings-toggle-row"><div><label id="analyzer-headers-label" for="analyzer-headers">Header and subject heuristics</label><p>Check message headers and subject patterns.</p></div><label class="toggle"><input id="analyzer-headers" type="checkbox" name="analyzer_headers" checked role="switch" aria-labelledby="analyzer-headers-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
      <div class="settings-form-row settings-toggle-row"><div><label id="analyzer-content-label" for="analyzer-content">Content and URL signals</label><p>Inspect message content and linked destinations.</p></div><label class="toggle"><input id="analyzer-content" type="checkbox" name="analyzer_content" checked role="switch" aria-labelledby="analyzer-content-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
      <div class="settings-form-row settings-toggle-row"><div><label id="analyzer-reputation-label" for="analyzer-reputation">Sender reputation</label><p>Use sender history as a scoring signal.</p></div><label class="toggle"><input id="analyzer-reputation" type="checkbox" name="analyzer_sender_reputation" checked role="switch" aria-labelledby="analyzer-reputation-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
      <div class="settings-form-row settings-toggle-row"><div><label id="analyzer-bayesian-label" for="analyzer-bayesian">Bayesian classification</label><p>Learn from spam and not-spam feedback.</p></div><label class="toggle"><input id="analyzer-bayesian" type="checkbox" name="analyzer_bayesian" checked role="switch" aria-labelledby="analyzer-bayesian-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
    </fieldset>
    <div class="settings-actions"><span id="admin-spam-status" role="status"></span><button class="pill-btn primary" type="submit">Save policy</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Sender lists</h2><p>Match a complete sender address. Allow-list entries override all scoring signals.</p></header>
  <form id="admin-spam-list-form" class="settings-inline"><select class="input" name="kind" aria-label="List type"><option value="allow_sender">Allow sender</option><option value="block_sender">Block sender</option></select><input class="input" type="email" name="pattern" placeholder="sender@example.test" required aria-label="Sender address or pattern"><button class="pill-btn primary" type="submit">Add sender</button></form>
  <div id="admin-spam-lists" class="settings-list"></div>
</section>
<section class="card settings-section"><header><h2>Bayesian training</h2><p id="admin-spam-training">Feedback from Report spam and Not spam trains the message corpus.</p></header><button class="pill-btn" id="admin-spam-reset" type="button">Reset training</button></section>"#
                .to_owned(),
        ),
        "backups" => (
            "Backups",
            r#"<section class="card settings-section"><header><h2>Scheduled backups</h2><p>Daily backups are stored as <code>backups/&lt;id&gt;.json</code> in the configured object store.</p></header>
  <form id="admin-backup-settings-form" class="settings-stack">
    <div class="settings-form-row settings-toggle-row"><div><label id="backup-enabled-label" for="backup-enabled">Enable daily backups</label><p>Store a scheduled backup each day.</p></div><label class="toggle"><input id="backup-enabled" type="checkbox" name="enabled" role="switch" aria-labelledby="backup-enabled-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row"><label for="backup-retention-days">Retention in days</label><input class="input" id="backup-retention-days" name="retention_days" type="number" min="1" max="3650" value="30"></div>
    <div class="settings-actions"><span id="admin-backup-settings-status" role="status"></span><button class="pill-btn primary" type="submit">Save settings</button><button class="pill-btn" id="admin-backup-create" type="button">Create now</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Backup history</h2><p>Download or remove stored snapshots.</p></header><div id="admin-backup-list" class="settings-list"><p class="settings-empty">Loading backups…</p></div></section>
<section class="card settings-section"><header><h2>Restore a backup</h2><p>Upload a JSON backup, review the per-table dry-run preview, then explicitly confirm restore.</p></header>
  <div class="settings-stack"><input id="admin-backup-file" type="file" accept="application/json,.json" aria-label="Backup file"><button class="pill-btn" id="admin-backup-preview" type="button">Preview restore</button><div id="admin-backup-preview-result" class="settings-list" aria-live="polite">Choose a backup file to preview.</div><button class="pill-btn primary" id="admin-backup-confirm" type="button" disabled>Confirm restore</button></div>
</section>"#
                .to_owned(),
        ),
        "branding" => (
            "Branding",
            format!(
                r#"<div class="card">
  <h2>Domain Branding</h2>
  <form id="branding-form" class="form-stack">
    <div><label class="field-label">Application Name</label><input class="input" name="app_name" value="{app}" aria-label="App name"></div>
    <div><label class="field-label">Accent Color</label><input class="input" name="accent_color" type="color" value="{accent}" style="width:72px;height:34px;padding:3px" aria-label="Accent color"></div>
    <div>
      <label class="field-label">Logo Image (PNG / JPG / WebP / GIF)</label>
      <input type="file" id="logo-file-input" accept="image/png,image/jpeg,image/webp,image/gif" class="input" aria-label="Logo image">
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
            r#"<section class="card settings-section"><header><h2>Workspace activity</h2><p>Audit events, inbound mail, webhook deliveries and sent messages in one timeline.</p></header>
  <form id="admin-activity-filter" class="settings-inline"><select class="input" name="kind" aria-label="Activity type"><option value="">All activity</option><option value="audit">Security / audit</option><option value="inbound">Inbound</option><option value="webhook">Webhooks</option><option value="send">Sent messages</option></select><input class="input" name="from" type="date" aria-label="From date"><input class="input" name="to" type="date" aria-label="To date"><button class="pill-btn" type="submit">Filter</button></form>
  <div id="admin-activity-list" class="settings-list"><p class="settings-empty">Loading activity…</p></div><div class="settings-actions"><button class="pill-btn" id="admin-activity-prev" type="button">Previous</button><span id="admin-activity-page">Page 1</span><button class="pill-btn" id="admin-activity-next" type="button">Next</button></div>
</section>"#
                .to_owned(),
        ),
        "audit-logs" => (
            "Audit Logs",
            r#"<section class="card settings-section"><header><h2>Security audit events</h2><p>Actor, source IP, target and timestamp for administrative and account-security changes.</p></header>
  <form id="admin-audit-filter" class="settings-inline"><input class="input" name="action" placeholder="Filter by action" aria-label="Filter by action"><input class="input" name="from" type="date" aria-label="From date"><input class="input" name="to" type="date" aria-label="To date"><button class="pill-btn" type="submit">Filter</button></form>
  <div id="admin-audit-list" class="settings-list"><p class="settings-empty">Loading audit log…</p></div><div class="settings-actions"><button class="pill-btn" id="admin-audit-prev" type="button">Previous</button><span id="admin-audit-page">Page 1</span><button class="pill-btn" id="admin-audit-next" type="button">Next</button></div>
</section>"#
                .to_owned(),
        ),
        "ai-usage" => (
            "AI Usage",
            r#"<section class="card settings-section"><header><h2>AI usage</h2><p>Token counts and estimated cost, grouped by user, model and UTC day.</p></header>
  <div id="admin-ai-usage-total" class="stat-grid"><div class="stat-card"><div class="stat-label">Requests</div><div class="stat-value">—</div></div><div class="stat-card"><div class="stat-label">Tokens</div><div class="stat-value">—</div></div><div class="stat-card"><div class="stat-label">Cost</div><div class="stat-value">—</div></div></div>
  <div id="admin-ai-usage-list" class="settings-list"><p class="settings-empty">Loading usage…</p></div>
  <h3>Daily usage</h3><div id="admin-ai-usage-daily" class="settings-list"><p class="settings-empty">Loading daily usage…</p></div>
</section>"#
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
<div class="settings-form-row"><label for="general-vapid-subject">Web Push contact</label><input class="input" id="general-vapid-subject" name="vapid_subject" value="{vapid_subject}" placeholder="mailto:admin@example.com"><small>Optional VAPID contact URI; defaults to postmaster at the APP_URL host.</small></div>
<div class="settings-form-row"><label for="general-signup">Signup mode</label><select class="input" id="general-signup" name="signup_mode"><option value="closed" {closed}>Closed</option><option value="invite" {invite}>Invite only</option><option value="open" {open}>Open</option></select></div>
<div class="settings-form-row"><label for="general-trash">Default trash retention (days)</label><input class="input" id="general-trash" name="trash_retention_days" type="number" min="0" max="3650" value="{trash}" required></div>
<div class="settings-form-row"><label for="general-size">Maximum message size (MB)</label><input class="input" id="general-size" name="max_message_size_mb" type="number" min="1" max="100" value="{size}" required></div>
<div class="settings-form-row"><label for="general-extensions">Blocked attachment extensions</label><input class="input" id="general-extensions" name="blocked_attachment_extensions" value="{extensions}" placeholder="exe, bat" aria-describedby="general-extensions-hint"><small id="general-extensions-hint">Stored for audit but unavailable for download.</small></div>
<div class="settings-form-row"><label for="general-timezone">Default time zone</label><input class="input" id="general-timezone" name="default_timezone" value="{timezone}" placeholder="UTC" required></div>
<div class="settings-actions"><span id="admin-general-status" role="status"></span><button type="submit" class="pill-btn primary">Save changes</button></div>
</form></section>"#,
                    name = encode_text(&general.workspace_name),
                    url = encode_text(&general.app_url),
                    vapid_subject = encode_text(general.vapid_subject.as_deref().unwrap_or("")),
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
            r#"<section class="card settings-section"><header><h2>Create admin API key</h2><p>Keys use Bearer authentication and are restricted to the scopes selected below. The token is shown once.</p></header>
  <form id="admin-api-key-form" class="settings-stack">
    <div class="settings-form-row"><label for="admin-key-name">Name</label><input class="input" id="admin-key-name" name="name" required maxlength="120" placeholder="Deployment automation"></div>
    <fieldset class="settings-stack settings-fieldset"><legend>Scopes</legend>
      <label><input type="checkbox" name="scope" value="accounts"> Accounts</label>
      <label><input type="checkbox" name="scope" value="domains"> Domains</label>
      <label><input type="checkbox" name="scope" value="mailboxes"> Mailboxes</label>
      <label><input type="checkbox" name="scope" value="messages"> Messages</label>
      <label><input type="checkbox" name="scope" value="send"> Send</label>
      <label><input type="checkbox" name="scope" value="storage"> Storage / backups</label>
      <label><input type="checkbox" name="scope" value="jmap"> JMAP</label>
    </fieldset>
    <div class="settings-form-row"><label for="admin-key-expiry">Expires in days (optional)</label><input class="input" id="admin-key-expiry" name="expires_in_days" type="number" min="1" max="3650" placeholder="Never"></div>
    <button class="pill-btn primary" type="submit">Create API key</button>
  </form>
</section>
<section class="card settings-section"><header><h2>Admin keys</h2><p>Last-used timestamps update at most once per minute.</p></header><div id="admin-api-key-list" class="settings-list"><p class="settings-empty">Loading API keys…</p></div></section>
<dialog id="admin-api-key-dialog" class="card" style="width:min(520px,calc(100vw - 32px));border:1px solid var(--border);border-radius:16px;background:var(--panel);color:var(--text)"><form method="dialog"><h2>API key created</h2><p>Copy this token now. It cannot be displayed again.</p><code id="admin-api-key-token"></code><div class="settings-actions"><button class="pill-btn" id="admin-api-key-copy" type="button">Copy token</button><button class="pill-btn primary" type="submit">Done</button></div></form></dialog>"#
                .to_owned(),
        ),
        "agent" => (
            "AI Agent",
            r#"<section class="card settings-section">
  <header><h2>AI Assistant Configuration</h2><p>Provider keys are encrypted at rest. Local mode stays deterministic and sends no mailbox data to an external service.</p></header>
  <form id="admin-agent-form" class="settings-stack">
    <div class="settings-form-row"><label for="admin-agent-provider">Provider</label><select class="input" id="admin-agent-provider" name="provider"><option value="local">Local deterministic</option><option value="openai">OpenAI</option><option value="anthropic">Anthropic</option><option value="gemini">Gemini</option><option value="anthropic-compatible">Anthropic-compatible</option><option value="workers-ai">Workers AI</option><option value="openai-compatible">OpenAI-compatible</option></select></div>
    <div class="settings-form-row"><label for="admin-agent-model">Model</label><input class="input" id="admin-agent-model" name="model" list="admin-agent-model-suggestions" maxlength="255" placeholder="Provider default"><datalist id="admin-agent-model-suggestions"></datalist></div>
    <div class="settings-form-row"><label for="admin-agent-key">API key</label><input class="input" id="admin-agent-key" name="api_key" type="password" autocomplete="new-password" placeholder="Enter a key for the selected provider"><small id="admin-agent-key-state"></small></div>
    <div class="settings-form-row"><label for="admin-agent-base-url">Base URL</label><input class="input" id="admin-agent-base-url" name="base_url" type="url" placeholder="https://api.example.com/v1"></div>
    <div class="settings-form-row"><label for="admin-agent-account">Workers AI account ID</label><input class="input" id="admin-agent-account" name="account_id" maxlength="100"></div>
    <div class="settings-form-row"><label for="admin-agent-temperature">Temperature</label><input class="input" id="admin-agent-temperature" name="temperature" type="number" min="0" max="2" step="0.1" value="0.2" required></div>
    <div class="settings-form-row"><label for="admin-agent-max-tokens">Max tokens</label><input class="input" id="admin-agent-max-tokens" name="max_tokens" type="number" min="1" max="65536" value="1024" required></div>
    <div class="settings-form-row"><label for="admin-agent-budget">Monthly token budget</label><input class="input" id="admin-agent-budget" name="monthly_token_budget" type="number" min="0" value="0" required><small>Zero means unlimited.</small></div>
    <div class="settings-actions"><button class="pill-btn primary" type="submit">Save configuration</button><button class="pill-btn" id="admin-agent-test" type="button">Test connection</button><span class="agent-test-result" id="admin-agent-status" role="status" aria-live="polite"></span></div>
  </form>
</section>
<section class="card settings-section">
  <header><h2>Mailbox assistant settings</h2><p>Choose which tools the assistant may use. Sending requires approval by default.</p></header>
  <form id="agent-mailbox-form" class="settings-stack">
    <div class="settings-form-row"><label for="agent-mailbox-select">Mailbox</label><select class="input" id="agent-mailbox-select" name="mailbox_id" required></select></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="agent-mailbox-enabled-label" for="agent-mailbox-enabled">Enable assistant for this mailbox</label><p>Allow the assistant to use this mailbox’s tools.</p></div><label class="toggle"><input id="agent-mailbox-enabled" type="checkbox" name="enabled" checked role="switch" aria-labelledby="agent-mailbox-enabled-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row"><label for="agent-mailbox-instructions">Instructions</label><textarea class="input" id="agent-mailbox-instructions" name="instructions" rows="4" maxlength="4000" placeholder="Additional guidance for this mailbox"></textarea></div>
    <fieldset class="settings-stack settings-fieldset"><legend>Allowed tools</legend>
      <label><input type="checkbox" name="allowed_tools" value="search_messages" checked> Search messages</label>
      <label><input type="checkbox" name="allowed_tools" value="read_message" checked> Read messages</label>
      <label><input type="checkbox" name="allowed_tools" value="list_threads" checked> List threads</label>
      <label><input type="checkbox" name="allowed_tools" value="list_messages" checked> List messages</label>
      <label><input type="checkbox" name="allowed_tools" value="draft_reply" checked> Draft replies</label>
      <label><input type="checkbox" name="allowed_tools" value="send_message" checked> Send messages</label>
      <label><input type="checkbox" name="allowed_tools" value="list_events" checked> List calendar events</label>
      <label><input type="checkbox" name="allowed_tools" value="create_event" checked> Create calendar events</label>
      <label><input type="checkbox" name="allowed_tools" value="search_contacts" checked> Search contacts</label>
    </fieldset>
    <div class="settings-form-row settings-toggle-row"><div><label id="agent-require-approval-label" for="agent-require-approval">Require approval before sending</label><p>Review and approve messages before they are sent.</p></div><label class="toggle"><input id="agent-require-approval" type="checkbox" name="require_approval_before_send" checked role="switch" aria-labelledby="agent-require-approval-label"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-actions"><button class="pill-btn primary" type="submit">Save mailbox settings</button><span id="agent-mailbox-status" role="status"></span></div>
  </form>
</section>"#
                .to_owned(),
        ),
        "licenses" => (
            "Licenses",
            r#"<div class="card">
  <h2>Open-Source MIT License</h2>
  <div style="margin-bottom:12px"><span class="status-pill ok">MIT License · All Features Unlocked</span></div>
  <p style="margin:0;color:var(--muted)"><code>WASI Mailer</code> and the <code>WASI Forge</code> framework are 100% clean-room pure-Rust open-source software under the MIT License. Domain branding, shared mailboxes, JMAP, Passkeys, TOTP MFA, Drive, Contacts, Calendar, Backups, and AI Assistant have zero license keys or paywalls.</p>
</div>"#
                .to_owned(),
        ),
        _ => {
            let overview = overview.cloned().unwrap_or_else(|| AdminOverviewData {
                users: users.len(),
                mailboxes: ctx.mailboxes.len(),
                ..AdminOverviewData::default()
            });
            let domain_transports = overview
                .domain_transports
                .iter()
                .map(|(domain, status)| format!(
                    r#"<div class="settings-list-row"><strong>{}</strong><span class="status-pill">{}</span></div>"#,
                    encode_text(domain),
                    encode_text(status),
                ))
                .collect::<String>();
            let migrations = overview
                .pending_migrations
                .iter()
                .map(|(version, name)| format!(
                    r#"<div class="settings-list-row"><strong>{}</strong><span>{}</span></div>"#,
                    encode_text(version),
                    encode_text(name),
                ))
                .collect::<String>();
            let recent_audit = overview
                .recent_audit
                .iter()
                .map(|(action, target, timestamp)| format!(
                    r#"<div class="settings-list-row"><span><strong>{}</strong><small>{}</small></span><time>{}</time></div>"#,
                    encode_text(action),
                    encode_text(target),
                    timestamp,
                ))
                .collect::<String>();
            (
                "Admin Overview",
                format!(
                    r#"<div class="stat-grid">
  <div class="stat-card"><div class="stat-label">Users</div><div class="stat-value">{}</div></div>
  <div class="stat-card"><div class="stat-label">Mailboxes</div><div class="stat-value">{}</div></div>
  <div class="stat-card"><div class="stat-label">Domains</div><div class="stat-value">{}</div></div>
  <div class="stat-card"><div class="stat-label">Messages</div><div class="stat-value">{}</div></div>
  <div class="stat-card"><div class="stat-label">Storage</div><div class="stat-value">{}</div><small>Drive files and attachments</small></div>
</div>
<section class="card settings-section"><header><h2>System health</h2></header><div class="settings-list">
  <div class="settings-list-row"><strong>Database</strong><span class="status-pill ok">{}</span></div>
  <div class="settings-list-row"><strong>Object storage</strong><span class="status-pill ok">{}</span></div>
  <div class="settings-list-row"><strong>Queue</strong><span class="status-pill ok">{}</span></div>
</div></section>
<section class="card settings-section"><header><h2>Mail transport by domain</h2><p>Transport adapter availability for each configured domain.</p></header><div class="settings-list">{}</div></section>
<section class="card settings-section"><header><h2>Pending migrations</h2><p>Database updates that have not been applied yet.</p></header><div class="settings-list">{}</div><div class="settings-actions"><span id="admin-migration-status" role="status"></span><button class="pill-btn" type="button" id="admin-apply-migrations" {}>Apply pending migrations</button></div></section>
<section class="card settings-section"><header><h2>Recent audit events</h2><a href="/audit-logs">View audit log</a></header><div class="settings-list">{}</div></section>"#,
                    overview.users,
                    overview.mailboxes,
                    overview.domains,
                    overview.messages,
                    super::format_bytes(u64::try_from(overview.storage_bytes).unwrap_or(0)),
                    encode_text(&overview.database),
                    encode_text(&overview.storage_health),
                    encode_text(&overview.queue_health),
                    if domain_transports.is_empty() { "<p class=\"settings-empty\">No domains configured.</p>" } else { &domain_transports },
                    if migrations.is_empty() { "<p class=\"settings-empty\">No pending migrations.</p>" } else { &migrations },
                    if overview.pending_migrations.is_empty() {
                        "hidden"
                    } else if overview.migration_apply_available {
                        ""
                    } else {
                        "disabled"
                    },
                    if recent_audit.is_empty() { "<p class=\"settings-empty\">No audit events yet.</p>" } else { &recent_audit },
                ),
            )
        }
    };

    let domain_id =
        encode_double_quoted_attribute(branding.map(|b| b.domain_id.as_str()).unwrap_or_default());
    let section_body = section_body.replace("__PRIMARY_DOMAIN_ID__", &domain_id);
    let head_actions = if section == "backups" {
        format!(
            r#"<a class="ico-btn" href="/api/admin/backup/export" title="Export JSON backup" aria-label="Export JSON backup">{ICO_DOWNLOAD}</a>"#
        )
    } else {
        String::new()
    };
    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">{page_title}</h1>
    </div>
    <div class="page-head-right">{head_actions}</div>
  </div>
  <div class="admin-main" data-domain-id="{domain_id}">{section_body}</div>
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

/// Renders one administrator account profile or management subpage.
#[must_use]
pub fn render_account_detail_page(
    ctx: &ShellContext<'_>,
    account: &User,
    section: &str,
    is_primary: bool,
    is_deleted: bool,
    current_is_primary: bool,
) -> String {
    let id = encode_text(&account.id);
    let name = encode_text(&account.display_name);
    let email = encode_text(&account.email);
    let active = |page: &str| if page == section { "active" } else { "" };
    let title = match section {
        "mailboxes" => "Mailbox access",
        "password" => "Reset password",
        "permissions" => "Permissions",
        _ => "Profile",
    };
    let content = format!(
        r#"<main class="pane page-pane"><div class="page-head"><div class="page-head-left"><a class="pill-btn" href="/accounts">← Accounts</a><h1 class="page-title">{title}</h1></div></div>
<div class="page-scroll"><section class="card settings-section"><header><h2>{name}</h2><p>{email} · {role}{primary}{deleted}</p></header>
<nav class="settings-subnav" aria-label="Account sections"><a class="{profile}" href="/accounts/{id}">Profile</a><a class="{mailboxes}" href="/accounts/{id}/mailboxes">Mailboxes</a><a class="{password}" href="/accounts/{id}/password">Password</a><a class="{permissions}" href="/accounts/{id}/permissions">Permissions</a></nav>
{body}</section></div></main>"#,
        title = title,
        name = name,
        email = email,
        role = if account.role == UserRole::Admin {
            "Admin"
        } else {
            "Member"
        },
        primary = if is_primary { " · Primary admin" } else { "" },
        deleted = if is_deleted {
            " · Deleted"
        } else if account.disabled {
            " · Disabled"
        } else {
            ""
        },
        profile = active("profile"),
        mailboxes = active("mailboxes"),
        password = active("password"),
        permissions = active("permissions"),
        body = match section {
            "mailboxes" => format!(
                r#"<div id="admin-account-detail" data-account-id="{id}"><h3>Mailbox access</h3><form id="admin-account-grant-form" class="settings-inline"><select class="input" id="admin-account-mailbox-select" name="mailbox_id" aria-label="Mailbox" required><option value="">Loading mailboxes…</option></select><select class="input" name="permission"><option value="read_only">Read only</option><option value="full_access">Write access</option></select><button class="pill-btn primary" type="submit">Grant access</button></form><div id="admin-account-mailbox-list" class="settings-list"></div></div>"#
            ),
            "password" => format!(
                r#"<form id="admin-account-password-form" data-account-id="{id}" class="settings-stack"><label for="admin-account-password">New password</label><input class="input" id="admin-account-password" name="password" type="password" minlength="12" autocomplete="new-password" required><div class="settings-actions"><span id="admin-account-password-status" role="status"></span><button class="pill-btn primary" type="submit">Reset password and revoke sessions</button></div></form>"#
            ),
            "permissions" => format!(
                r#"<form id="admin-account-permissions-form" data-account-id="{id}" class="settings-stack"><div id="admin-account-permission-list" class="settings-list"></div><div class="settings-actions"><span id="admin-account-permissions-status" role="status"></span><button class="pill-btn primary" type="submit">Save permissions</button></div></form>"#
            ),
            _ => format!(
                r#"<form id="admin-account-profile-form" data-account-id="{id}" class="settings-stack"><label for="admin-account-name">Display name</label><input class="input" id="admin-account-name" name="display_name" value="{name}" required><label for="admin-account-email">Email</label><input class="input" id="admin-account-email" name="email" type="email" value="{email}" required><label for="admin-account-role">Role</label><select class="input" id="admin-account-role" name="role"><option value="member" {member}>Member</option><option value="admin" {admin}>Admin</option></select><div class="settings-actions"><span id="admin-account-profile-status" role="status"></span><button class="pill-btn primary" type="submit">Save profile</button></div></form><div class="settings-actions">{status}{delete}{transfer}</div>"#,
                member = if is_primary {
                    "disabled"
                } else if account.role == UserRole::Member {
                    "selected"
                } else {
                    ""
                },
                admin = if account.role == UserRole::Admin {
                    "selected"
                } else {
                    ""
                },
                status = if is_primary || is_deleted {
                    String::new()
                } else {
                    format!(
                        r#"<button class="pill-btn" type="button" data-account-status="{id}" data-disabled="{}">{}</button>"#,
                        account.disabled,
                        if account.disabled {
                            "Enable account"
                        } else {
                            "Disable account"
                        }
                    )
                },
                delete = if is_primary {
                    String::new()
                } else if is_deleted {
                    format!(
                        r#"<button class="pill-btn" type="button" data-account-restore="{id}">Restore account</button>"#
                    )
                } else {
                    format!(
                        r#"<button class="pill-btn danger" type="button" data-account-delete="{id}">Delete account</button>"#
                    )
                },
                transfer = if current_is_primary
                    && !is_primary
                    && !is_deleted
                    && !account.disabled
                    && account.role == UserRole::Admin
                {
                    format!(
                        r#"<button class="pill-btn" type="button" data-account-primary="{id}">Transfer primary admin</button>"#
                    )
                } else {
                    String::new()
                },
            ),
        },
    );
    let section_nav = "admin:accounts";
    let admin_ctx = ShellContext {
        user: ctx.user,
        mailboxes: ctx.mailboxes,
        active_mailbox_id: ctx.active_mailbox_id,
        folders: ctx.folders,
        active_nav: section_nav,
        branding: ctx.branding,
        shortcuts_enabled: ctx.shortcuts_enabled,
    };
    render_shell_page(&admin_ctx, title, &content)
}

/// Renders the administrator detail view for a domain mailbox.
#[must_use]
pub fn render_admin_mailbox_detail_page(
    ctx: &ShellContext<'_>,
    mailbox_id: &str,
    address: &str,
    display_name: &str,
    catch_all: bool,
    users: &[User],
) -> String {
    let id = encode_text(mailbox_id);
    let address = encode_text(address);
    let display_name = encode_text(display_name);
    let options = users
        .iter()
        .map(|user| {
            format!(
                r#"<option value="{id}">{email} · {name}</option>"#,
                id = encode_text(&user.id),
                email = encode_text(&user.email),
                name = encode_text(&user.display_name),
            )
        })
        .collect::<String>();
    let content = format!(
        r#"<main class="pane page-pane"><div class="page-head"><div class="page-head-left"><a class="pill-btn" href="/mailboxes">← Mailboxes</a><h1 class="page-title">{address}</h1></div></div>
<div class="page-scroll"><section class="card settings-section"><header><h2>{display_name}</h2><p>{address}</p></header>
<div id="admin-mailbox-detail" data-mailbox-id="{id}">
<section class="settings-block"><h3>Catch-all</h3><div class="settings-form-row settings-toggle-row"><div><label id="admin-mailbox-catchall-label" for="admin-mailbox-catchall">Deliver unmatched domain mail to this mailbox</label><p>Accept messages that do not match a named mailbox.</p></div><label class="toggle"><input id="admin-mailbox-catchall" type="checkbox" {checked} role="switch" aria-labelledby="admin-mailbox-catchall-label"><span class="toggle-track" aria-hidden="true"></span></label></div><button class="pill-btn" id="admin-mailbox-catchall-save" type="button">Save catch-all</button></section>
<section class="settings-block"><h3>Aliases</h3><form id="admin-mailbox-alias-form" class="settings-inline"><input class="input" name="address" type="email" placeholder="alias@example.test" required><input class="input" name="display_name" placeholder="Display name" aria-label="Display name"><button class="pill-btn primary" type="submit">Add alias</button></form><div id="admin-mailbox-alias-list" class="settings-list"></div></section>
<section class="settings-block"><h3>Sharing access</h3><form id="admin-mailbox-acl-form" class="settings-inline"><select class="input" name="user_id" required>{options}</select><select class="input" name="permission"><option value="read_only">Read only</option><option value="send_on_behalf">Send on behalf</option><option value="send_as">Send as</option><option value="full_access">Full access</option></select><button class="pill-btn primary" type="submit">Grant</button></form><div id="admin-mailbox-acl-list" class="settings-list"></div></section>
<section class="settings-block danger-zone"><h3>Delete mailbox</h3><p>Type <code>{address}</code> to permanently delete this mailbox and its contents.</p><form id="admin-mailbox-delete-form"><input class="input" name="confirm_address" autocomplete="off" placeholder="Type the mailbox address" required><button class="pill-btn danger" type="submit">Delete mailbox</button></form></section>
</div></section></div></main>"#,
        checked = if catch_all { "checked" } else { "" },
    );
    let admin_ctx = ShellContext {
        user: ctx.user,
        mailboxes: ctx.mailboxes,
        active_mailbox_id: ctx.active_mailbox_id,
        folders: ctx.folders,
        active_nav: "admin:mailboxes",
        branding: ctx.branding,
        shortcuts_enabled: ctx.shortcuts_enabled,
    };
    render_shell_page(&admin_ctx, "Mailbox detail", &content)
}
