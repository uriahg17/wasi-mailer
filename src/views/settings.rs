//! User settings views.

use super::shell::{ShellContext, render_shell_page};
use crate::mfa::PasskeyCredential;
use html_escape::encode_text;

/// Renders a section of the user settings workspace.
#[must_use]
pub fn render_settings_page(
    ctx: &ShellContext<'_>,
    passkeys: &[PasskeyCredential],
    section: &str,
) -> String {
    let mut pk_html = String::new();
    for p in passkeys {
        pk_html.push_str(&format!(
            r#"<div class="drive-list-row" style="grid-template-columns:1fr auto">
  <span>{name}</span><span class="drive-file-meta">{id}</span>
</div>"#,
            name = encode_text(&p.label),
            id = encode_text(&p.credential_id),
        ));
    }
    if pk_html.is_empty() {
        pk_html
            .push_str(r#"<p style="color:var(--muted);margin:0">No passkeys registered yet.</p>"#);
    }
    let (title, body) = match section {
        "account" => (
            "Account",
            format!(
                r#"<section class="card settings-section"><header><h2>Profile</h2><p>Manage your account identity and recovery address.</p></header>
  <div class="settings-form-row"><div><label for="settings-display-name">Display name</label><p>Shown to people you email.</p></div><input id="settings-display-name" class="input" value="{name}" autocomplete="name"></div>
  <div class="settings-form-row"><div><label>Email address</label><p>Your sign-in address.</p></div><strong>{email}</strong></div>
  <div class="settings-form-row"><div><label for="settings-reset-email">Recovery email</label><p>Used to help recover your account.</p></div><input id="settings-reset-email" class="input" type="email" autocomplete="email"></div>
</section>"#,
                name = encode_text(&ctx.user.display_name),
                email = encode_text(&ctx.user.email),
            ),
        ),
        "inbox" => (
            "Inbox",
            r#"<section class="card settings-section"><header><h2>Preferences</h2><p>Customize how mail is displayed and handled.</p></header>
  <div class="seg-pills">
    <button type="button" class="seg-btn" data-set-theme="system">Auto</button>
    <button type="button" class="seg-btn" data-set-theme="light">Light</button>
    <button type="button" class="seg-btn" data-set-theme="dark">Dark</button>
  </div>
  <label class="settings-toggle"><input type="checkbox" checked><span>Group messages into conversations</span></label>
  <label class="settings-toggle"><input type="checkbox"><span>Load remote images automatically</span></label>
</section>"#
                .to_owned(),
        ),
        "security" => (
            "Security",
            format!(
                r#"<section class="card settings-section"><header><h2>Passkeys</h2><p>Sign in securely without a password.</p></header>{pk_html}</section>
<section class="card settings-section"><header><h2>Sessions and devices</h2><p>Review recent sign-ins and revoke sessions you no longer use.</p></header><p>No other active sessions.</p></section>
<section class="card settings-section"><header><h2>Multi-factor authentication</h2><p>Use an authenticator app or recovery codes.</p></header><a class="pill-btn" href="/api/mfa/totp/enroll">Manage authenticator</a></section>"#
            ),
        ),
        "api-keys" => (
            "API keys",
            r#"<section class="card settings-section"><header><h2>API keys</h2><p>Create scoped keys for applications and integrations.</p></header><p>No API keys have been created.</p><button class="pill-btn primary" type="button">Create API key</button></section>"#.to_owned(),
        ),
        "app-passwords" => (
            "App passwords",
            r#"<section class="card settings-section"><header><h2>App passwords</h2><p>Use a separate password for mail clients that cannot use passkeys.</p></header><p>No app passwords have been created.</p><button class="pill-btn primary" type="button">Create app password</button></section>"#.to_owned(),
        ),
        "rules" => (
            "Rules",
            r#"<section class="card settings-section"><header><h2>Inbox rules</h2><p>Automatically organize incoming messages.</p></header><p>No rules have been created.</p><button class="pill-btn primary" type="button">Create rule</button></section>"#.to_owned(),
        ),
        "mailboxes" => (
            "Mailboxes",
            r#"<section class="card settings-section"><header><h2>Mailboxes and aliases</h2><p>Manage signatures, aliases, sharing, and retention.</p></header><p>Select a mailbox to configure its settings.</p></section>"#.to_owned(),
        ),
        "import" => (
            "Import",
            r#"<section class="card settings-section"><header><h2>Import mail</h2><p>Import a mailbox archive or connect an IMAP account.</p></header><p>No imports have been started.</p><button class="pill-btn primary" type="button">Start import</button></section>"#.to_owned(),
        ),
        "export" => (
            "Export",
            r#"<section class="card settings-section"><header><h2>Export data</h2><p>Download your contacts, calendar, or mailbox archive.</p></header><a class="pill-btn" href="/api/contacts/export.vcf">Export contacts</a><a class="pill-btn" href="/api/calendar/export.ics">Export calendar</a></section>"#.to_owned(),
        ),
        _ => ("Settings", String::new()),
    };
    let content = format!(
        r#"<main class="pane page-pane settings-workspace">
  <div class="page-head">
    <div class="page-head-left"><h1 class="page-title">{title}</h1></div>
  </div>
  <div class="page-scroll">
    {body}
  </div>
</main>"#,
    );
    render_shell_page(ctx, "Settings", &content)
}
