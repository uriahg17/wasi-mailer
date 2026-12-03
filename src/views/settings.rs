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
            r#"<div class="settings-list-row" data-passkey-id="{id}">
  <span>{name}<small>{id}</small></span><span><button class="pill-btn" type="button" data-rename-passkey="{id}">Rename</button> <button class="pill-btn danger" type="button" data-delete-passkey="{id}">Remove</button></span>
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
  <form id="settings-profile-form" class="settings-stack">
    <div class="settings-form-row"><div><label for="settings-display-name">Display name</label><p>Shown to people you email.</p></div><input id="settings-display-name" name="display_name" class="input" value="{name}" autocomplete="name" required maxlength="80"></div>
    <div class="settings-form-row"><div><label>Email address</label><p>Your sign-in address.</p></div><strong>{email}</strong></div>
    <div class="settings-form-row"><div><label for="settings-reset-email">Recovery email</label><p>Used to help recover your account.</p></div><input id="settings-reset-email" name="reset_email" class="input" type="email" autocomplete="email"></div>
    <div class="settings-form-row"><div><label for="settings-time-zone">Time zone</label><p>Used for dates and scheduling.</p></div><select id="settings-time-zone" name="time_zone" class="input"></select></div>
    <div class="settings-form-row"><div><label for="settings-avatar">Avatar</label><p>PNG, JPG, or WebP · up to 2 MB.</p></div><div class="settings-avatar-control"><img id="settings-avatar-preview" alt="" hidden><input id="settings-avatar" type="file" accept="image/png,image/jpeg,image/webp"><button class="pill-btn" id="settings-avatar-remove" type="button">Remove photo</button></div></div>
    <div class="settings-actions"><span id="settings-profile-status" role="status"></span><button class="pill-btn primary" type="submit">Save changes</button></div>
  </form>
</section>"#,
                name = encode_text(&ctx.user.display_name),
                email = encode_text(&ctx.user.email),
            ),
        ),
        "inbox" => (
            "Inbox",
            format!(
                r#"<section class="card settings-section"><header><h2>Appearance</h2><p>Choose how your inbox looks and feels.</p></header>
  <form id="settings-preferences-form" class="settings-stack">
    <div class="settings-form-row"><div><label for="settings-theme">Theme</label></div><select id="settings-theme" name="theme" class="input"><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></div>
    <div class="settings-form-row"><div><label for="settings-density">Density</label></div><select id="settings-density" name="density" class="input"><option value="comfortable">Comfortable</option><option value="compact">Compact</option></select></div>
    <div class="settings-form-row"><div><label for="settings-layout">Reading layout</label></div><select id="settings-layout" name="reading_layout" class="input"><option value="split">Split pane</option><option value="list">Full page</option></select></div>
    <div class="settings-form-row"><div><label for="settings-remote-content">Remote content</label><p>External images can reveal when and where you read mail.</p></div><select id="settings-remote-content" name="remote_content" class="input"><option value="ask">Ask each time</option><option value="always">Always load</option><option value="never">Never load</option></select></div>
    <div class="settings-form-row"><div><label for="settings-undo-send">Undo send</label></div><select id="settings-undo-send" name="undo_send_seconds" class="input"><option value="0">Off</option><option value="5">5 seconds</option><option value="10">10 seconds</option><option value="15">15 seconds</option><option value="30">30 seconds</option></select></div>
    <div class="settings-form-row"><div><label for="settings-trash-retention">Trash retention</label><p>Expired messages are permanently removed during cleanup.</p></div><select id="settings-trash-retention" name="trash_retention_days" class="input"><option value="0">Never delete</option><option value="7">7 days</option><option value="30">30 days</option><option value="60">60 days</option></select></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="conversation-view-label" for="settings-conversation-view">Group messages into conversations</label><p id="conversation-view-hint">Keep messages from the same thread together.</p></div><label class="toggle"><input id="settings-conversation-view" type="checkbox" name="conversation_view" role="switch" aria-labelledby="conversation-view-label" aria-describedby="conversation-view-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="latest-first-label" for="settings-latest-first">Show newest messages first</label><p id="latest-first-hint">Sort conversations by their most recent message.</p></div><label class="toggle"><input id="settings-latest-first" type="checkbox" name="latest_first" role="switch" aria-labelledby="latest-first-label" aria-describedby="latest-first-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="shortcuts-enabled-label" for="settings-shortcuts-enabled">Enable keyboard shortcuts</label><p id="shortcuts-enabled-hint">Use shortcuts to navigate and manage messages.</p></div><label class="toggle"><input id="settings-shortcuts-enabled" type="checkbox" name="shortcuts_enabled" role="switch" aria-labelledby="shortcuts-enabled-label" aria-describedby="shortcuts-enabled-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="notifications-enabled-label" for="settings-notifications-enabled">Desktop notifications</label><p id="notifications-enabled-hint">Allow browser notifications for incoming messages.</p></div><label class="toggle"><input id="settings-notifications-enabled" type="checkbox" name="notifications_enabled" role="switch" aria-labelledby="notifications-enabled-label" aria-describedby="notifications-enabled-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="push-enabled-label" for="settings-push-enabled">Web Push notifications</label><p id="settings-push-status" role="status" class="muted">Receive notifications in this browser when WASI Mailer is in the background.</p></div><label class="toggle"><input id="settings-push-enabled" type="checkbox" role="switch" aria-labelledby="push-enabled-label" aria-describedby="settings-push-status"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row settings-toggle-row"><div><label id="track-opens-label" for="settings-track-opens">Enable open tracking by default</label><p id="track-opens-hint">Add a tracking pixel to outgoing messages.</p></div><label class="toggle"><input id="settings-track-opens" type="checkbox" name="track_opens_default" role="switch" aria-labelledby="track-opens-label" aria-describedby="track-opens-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-actions"><span id="settings-inbox-status" role="status"></span><button class="pill-btn primary" type="submit">Save preferences</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Automatic reply</h2><p>Send one response per sender during the configured repeat window.</p></header>
  <div class="settings-form-row"><div><label for="settings-mailbox">Mailbox</label></div><select id="settings-mailbox" class="input">{mailboxes}</select></div>
  <form id="settings-auto-reply-form" class="settings-stack">
    <div class="settings-form-row settings-toggle-row"><div><label id="auto-reply-enabled-label" for="settings-auto-reply-enabled">Send automatic replies</label><p id="auto-reply-enabled-hint">Reply to senders during the configured schedule.</p></div><label class="toggle"><input id="settings-auto-reply-enabled" type="checkbox" name="enabled" role="switch" aria-labelledby="auto-reply-enabled-label" aria-describedby="auto-reply-enabled-hint"><span class="toggle-track" aria-hidden="true"></span></label></div>
    <div class="settings-form-row"><label for="settings-reply-subject">Subject</label><input id="settings-reply-subject" name="subject" class="input" maxlength="200"></div>
    <div class="settings-form-row"><label for="settings-reply-body">Message</label><textarea id="settings-reply-body" name="body_text" class="input" rows="5"></textarea></div>
    <div class="settings-form-row"><label for="settings-reply-start">Start</label><input id="settings-reply-start" name="starts_at" type="datetime-local" class="input"></div>
    <div class="settings-form-row"><label for="settings-reply-end">End</label><input id="settings-reply-end" name="ends_at" type="datetime-local" class="input"></div>
    <div class="settings-form-row"><label for="settings-reply-days">Repeat after</label><select id="settings-reply-days" name="once_per_days" class="input"><option value="1">1 day</option><option value="4">4 days</option><option value="7">7 days</option><option value="14">14 days</option></select></div>
    <div class="settings-actions"><span id="settings-auto-reply-status" role="status"></span><button class="pill-btn primary" type="submit">Save reply</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Recipient aliases</h2><p>Addresses that deliver mail to this mailbox.</p></header>
  <form id="settings-alias-form" class="settings-inline"><input name="address" class="input" type="email" placeholder="alias@example.com" required aria-label="Alias address"><input name="display_name" class="input" placeholder="Display name" aria-label="Display name"><button class="pill-btn" type="submit">Add alias</button></form>
  <div id="settings-alias-list" class="settings-list"></div>
</section>"#,
                mailboxes = ctx.mailboxes.iter().map(|mailbox| format!(
                    r#"<option value="{}">{}</option>"#,
                    encode_text(&mailbox.id),
                    encode_text(&mailbox.address),
                )).collect::<String>(),
            ),
        ),
        "security" => (
            "Security",
            format!(
                r#"<section class="card settings-section"><header><h2>Password</h2><p>Choose a unique password with at least 12 characters.</p></header>
  <form id="settings-password-form" class="settings-stack">
    <input class="input" type="password" name="current_password" autocomplete="current-password" placeholder="Current password" required aria-label="Current password">
    <input class="input" type="password" name="new_password" autocomplete="new-password" placeholder="New password" minlength="12" required aria-label="New password">
    <input class="input" type="password" name="confirm_password" autocomplete="new-password" placeholder="Confirm new password" minlength="12" required aria-label="Confirm new password">
    <div class="settings-actions"><span id="settings-password-status" role="status"></span><button class="pill-btn primary" type="submit">Update password</button></div>
  </form>
</section>
<section class="card settings-section"><header><h2>Authenticator</h2><p>Use a time-based code and single-use recovery codes.</p></header>
  <div class="settings-actions settings-totp-actions"><span id="settings-totp-status">Not enabled</span><button class="pill-btn" id="settings-totp-enroll" type="button">Set up authenticator</button><button class="pill-btn" id="settings-totp-recovery" type="button" hidden>Regenerate recovery codes</button><button class="pill-btn danger" id="settings-totp-disable" type="button" hidden>Disable</button></div>
</section>
<section class="card settings-section"><header><h2>Passkeys</h2><p>Sign in securely without a password.</p></header>{pk_html}<div class="settings-actions"><button class="pill-btn" id="settings-passkey-add" type="button">Add passkey</button></div></section>
<section class="card settings-section"><header><h2>Sessions and devices</h2><p>Review recent sign-ins and revoke sessions you no longer use.</p></header>
  <div id="settings-session-list" class="settings-list"></div><div class="settings-actions"><button class="pill-btn danger" id="settings-revoke-sessions" type="button">Sign out other sessions</button></div>
</section>
<section class="card settings-section"><header><h2>Device keys</h2><p>App passwords give clients access to JMAP.</p></header><div id="settings-app-password-list" class="settings-list"></div></section>
<div id="totp-modal" class="modal-backdrop"><div class="modal-card settings-dialog"><header><h2>Set up authenticator</h2><button class="icon-btn" data-close-modal="totp-modal" aria-label="Close">×</button></header><p>Scan the QR code, then enter a current six-digit code to confirm.</p><div id="totp-qr" class="settings-qr"></div><code id="totp-secret"></code><form id="totp-confirm-form" class="settings-inline"><input class="input" name="code" inputmode="numeric" autocomplete="one-time-code" placeholder="6-digit code" required><button class="pill-btn primary" type="submit">Confirm</button></form><div id="totp-recovery-codes" class="settings-recovery-codes"></div></div></div>
<div id="recovery-modal" class="modal-backdrop"><div class="modal-card settings-dialog"><header><h2>Save recovery codes</h2><button class="icon-btn" data-close-modal="recovery-modal" aria-label="Close">×</button></header><p>Each code can be used once. Store them somewhere safe.</p><div id="recovery-codes" class="settings-recovery-codes"></div><button class="pill-btn" id="recovery-copy" type="button">Copy codes</button></div></div>"#
            ),
        ),
        "api-keys" => (
            "API keys",
            format!(r#"<section class="card settings-section"><header><h2>Create an API key</h2><p>Use a unique key with only the access your integration needs. The secret is shown once. <a href="/settings/api-docs">API docs</a></p></header>
  <form id="settings-api-key-form" class="settings-stack"><input class="input" name="name" placeholder="Key name" maxlength="80" required aria-label="Key name">
    <div class="settings-scopes"><label><input type="checkbox" name="scope" value="messages:read"> Read mail</label><label><input type="checkbox" name="scope" value="messages:write"> Manage mail</label><label><input type="checkbox" name="scope" value="send"> Send mail</label><label><input type="checkbox" name="scope" value="contacts"> Contacts</label><label><input type="checkbox" name="scope" value="calendar"> Calendar</label><label><input type="checkbox" name="scope" value="drive"> Drive</label><label><input type="checkbox" name="scope" value="jmap"> JMAP</label><label><input type="checkbox" name="scope" value="mcp"> MCP tools</label></div>
    <label for="settings-api-mailboxes">Limit to mailboxes (optional)</label><select id="settings-api-mailboxes" class="input" name="mailbox_ids" multiple>{mailboxes}</select>
    <select name="expires_in_days" class="input" aria-label="Expiration"><option value="">No expiration</option><option value="30">30 days</option><option value="90">90 days</option><option value="365">1 year</option></select>
    <div class="settings-actions"><span id="settings-api-key-status" role="status"></span><button class="pill-btn primary" type="submit">Create key</button></div>
  </form></section>
<section class="card settings-section"><header><h2>Your API keys</h2><p>Revoke keys you no longer use.</p></header><div id="settings-api-key-list" class="settings-list"></div></section>
<div id="api-key-modal" class="modal-backdrop"><div class="modal-card"><header><h2>Copy your API key</h2><button class="icon-btn" data-close-modal="api-key-modal" aria-label="Close">×</button></header><p>This secret will not be shown again.</p><code id="api-key-once"></code><button class="pill-btn" id="api-key-copy" type="button">Copy key</button></div></div>"#,
                mailboxes = ctx.mailboxes.iter().map(|mailbox| format!(r#"<option value="{}">{}</option>"#, encode_text(&mailbox.id), encode_text(&mailbox.address))).collect::<String>(),
            ),
        ),
        "app-passwords" => (
            "App passwords",
            r#"<section class="card settings-section"><header><h2>App passwords</h2><p>Use a separate password for JMAP clients. Each password is a device key and can be revoked independently.</p></header>
  <form id="settings-app-password-form" class="settings-inline"><input class="input" name="label" placeholder="Device name" maxlength="80" required aria-label="Device name"><button class="pill-btn primary" type="submit">Create app password</button></form></section>
<section class="card settings-section"><header><h2>Connected devices</h2><p>Revoke access for devices you no longer use.</p></header><div id="settings-app-password-list" class="settings-list"></div></section>
<div id="app-password-modal" class="modal-backdrop"><div class="modal-card"><header><h2>Save your app password</h2><button class="icon-btn" data-close-modal="app-password-modal" aria-label="Close">×</button></header><p>This password is shown once. Scan the QR code to configure your JMAP client.</p><div id="app-password-qr"></div><p>Server: <code id="app-password-server"></code></p><p>Username: <code id="app-password-username"></code></p><p>Password: <code id="app-password-once"></code></p><button class="pill-btn" id="app-password-copy" type="button">Copy password</button></div></div>"#.to_owned(),
        ),
        "rules" => (
            "Rules",
            format!(
                r#"<section class="card settings-section"><header><h2>Inbox rules</h2><p>Automatically organize incoming messages.</p></header>
<div class="settings-inline"><label for="settings-rule-mailbox">Mailbox</label><select class="input" id="settings-rule-mailbox">{mailboxes}</select><button class="pill-btn primary" type="button" id="settings-rule-create">Create rule</button></div>
<div class="settings-list" id="settings-rule-list"></div></section>
<div class="modal-backdrop" id="settings-rule-modal"><div class="modal-card settings-dialog"><header><h2 id="settings-rule-title">Create rule</h2><button class="icon-btn" type="button" data-close-modal="settings-rule-modal" aria-label="Close">×</button></header>
<form id="settings-rule-form" class="settings-stack"><input type="hidden" name="id"><label>Rule name<input class="input" name="name" maxlength="80" required></label>
<label>Match<select class="input" name="match_mode"><option value="all">All conditions</option><option value="any">Any condition</option></select></label>
<div class="settings-rule-row-heading"><strong>Conditions</strong><button class="icon-btn" type="button" data-rule-add="condition" aria-label="Add condition" title="Add condition">+</button></div>
<div id="settings-rule-conditions" class="settings-stack"></div>
<div class="settings-rule-row-heading"><strong>Actions</strong><button class="icon-btn" type="button" data-rule-add="action" aria-label="Add action" title="Add action">+</button></div>
<div id="settings-rule-actions" class="settings-stack"></div>
<template id="settings-rule-condition-template"><div class="settings-rule-row" data-rule-condition-row><div class="settings-rule-row-fields"><div class="settings-form-row"><label>Condition field<select class="input" name="field"><option value="from">From</option><option value="to">To</option><option value="cc">Cc</option><option value="subject">Subject</option><option value="body">Body</option><option value="has_attachment">Has attachment</option><option value="size_gt">Size greater than (bytes)</option></select></label><label>Comparison<select class="input" name="op"><option value="contains">Contains</option><option value="not_contains">Does not contain</option><option value="equals">Equals</option><option value="starts_with">Starts with</option><option value="ends_with">Ends with</option><option value="matches_domain">Matches domain</option></select></label></div><label>Value<input class="input" name="value" required></label></div><button class="icon-btn" type="button" data-rule-remove="condition" aria-label="Remove condition" title="Remove condition">×</button></div></template>
<template id="settings-rule-action-template"><div class="settings-rule-row" data-rule-action-row><div class="settings-rule-row-fields"><label>Action<select class="input" name="action"><option value="move_to_folder">Move to folder</option><option value="mark_read">Mark read</option><option value="star">Star</option><option value="mark_spam">Mark spam</option><option value="trash">Move to trash</option><option value="skip_inbox">Archive</option><option value="forward_to">Forward to (stored)</option></select></label><label>Folder or forwarding address<input class="input" name="action_value"></label></div><button class="icon-btn" type="button" data-rule-remove="action" aria-label="Remove action" title="Remove action">×</button></div></template>
<div class="settings-actions"><button class="pill-btn" type="button" data-close-modal="settings-rule-modal">Cancel</button><button class="pill-btn primary" type="submit">Save rule</button></div></form></div></div>"#,
                mailboxes = ctx.mailboxes.iter().filter(|mailbox| mailbox.permission == "full_access").map(|mailbox| format!(
                    r#"<option value="{}">{}</option>"#,
                    encode_text(&mailbox.id),
                    encode_text(&mailbox.address),
                )).collect::<String>(),
            ),
        ),
        "mailboxes" => (
            "Mailboxes",
            format!(
                r#"<section class="card settings-section"><header><h2>Your mailboxes</h2><p>Manage each mailbox's identity, signature, aliases, and sharing.</p></header><div class="settings-list">{items}</div></section>"#,
                items = ctx.mailboxes.iter().map(|mailbox| format!(
                    r#"<a class="settings-list-row mailbox-settings-link" href="/settings/mailboxes/{id}"><span class="mailbox-settings-identity"><span class="mailbox-avatar-fallback">{initial}</span><img class="mailbox-list-avatar" data-mailbox-avatar hidden src="/api/settings/mailboxes/{id}/avatar" alt=""><span><strong>{display_name}</strong><small>{address}</small></span></span><span class="count-pill">{role}</span></a>"#,
                    id = encode_text(&mailbox.id),
                    display_name = encode_text(&mailbox.display_name),
                    address = encode_text(&mailbox.address),
                    role = encode_text(&mailbox.permission.replace('_', " ")),
                    initial = encode_text(mailbox.display_name.chars().next().unwrap_or('M').to_string().as_str()),
                )).collect::<String>(),
            ),
        ),
        "import" => (
            "Import",
            format!(
                r#"<section class="card settings-section"><header><h2>Import mail</h2><p>Upload MBOX, Google Takeout MBOX, or individual EML messages. Jobs resume safely and skip duplicate Message-IDs.</p></header>
<form id="settings-import-form" class="settings-stack"><label>Mailbox<select class="input" name="mailbox_id">{mailboxes}</select></label><label>Source<select class="input" name="source"><option value="mbox">MBOX archive</option><option value="takeout">Google Takeout MBOX</option><option value="eml">EML message(s)</option></select></label><label>Archive<input class="input" name="file" type="file" accept=".mbox,.eml,message/rfc822" multiple required></label><div class="settings-actions"><span id="settings-import-status" role="status"></span><button class="pill-btn primary" type="submit">Queue import</button></div></form></section>
<section class="card settings-section"><header><h2>Import jobs</h2><p>Track progress, cancel a job, or resume it later.</p></header><div id="settings-import-jobs" class="settings-list"></div></section>
<section class="card settings-section"><header><h2>IMAP</h2><p>Connect to an IMAP server to import a folder. Available on the native server only; passwords are never stored.</p></header>
<form id="settings-imap-form" class="settings-stack"><div class="settings-form-row"><label>Host<input class="input" name="host" required></label><label>Port<input class="input" name="port" type="number" value="993" min="1" max="65535" required></label></div>
<label>Destination mailbox<select class="input" name="mailbox_id">{mailboxes}</select></label><div class="settings-form-row settings-toggle-row"><div><label id="imap-tls-label" for="settings-imap-tls">Use TLS</label><p id="imap-tls-hint">Encrypt traffic to the IMAP server.</p></div><label class="toggle"><input id="settings-imap-tls" type="checkbox" name="tls" checked role="switch" aria-labelledby="imap-tls-label" aria-describedby="imap-tls-hint"><span class="toggle-track" aria-hidden="true"></span></label></div><label>Username<input class="input" name="username" autocomplete="username" required></label><label>Password<input class="input" name="password" type="password" autocomplete="current-password" required></label>
<div class="settings-form-row"><label>Folder<select class="input" name="folder"><option value="INBOX">INBOX</option></select></label><button class="pill-btn" type="button" id="settings-imap-folders">Load folders</button></div>
<button class="pill-btn primary" type="submit">Start IMAP import</button><p class="settings-empty" id="settings-imap-status" role="status"></p></form></section>"#,
                mailboxes = ctx.mailboxes.iter().filter(|mailbox| mailbox.permission == "full_access").map(|mailbox| format!(
                    r#"<option value="{}">{}</option>"#, encode_text(&mailbox.id), encode_text(&mailbox.address)
                )).collect::<String>(),
            ),
        ),
        "export" => (
            "Export",
            format!(
                r#"<section class="card settings-section"><header><h2>Export data</h2><p>Download a mailbox archive or your contacts and calendar.</p></header><div class="settings-stack"><label>Mailbox<select class="input" id="settings-export-mailbox">{mailboxes}</select></label><a class="pill-btn primary" id="settings-export-mbox" href="/api/export/messages?format=mbox&mailbox_id={first}">Download MBOX</a><div class="settings-actions settings-actions-wrap"><a class="pill-btn" href="/api/contacts.vcf">Export contacts (.vcf)</a><a class="pill-btn" href="/api/calendar.ics">Export calendar (.ics)</a></div></div></section>"#,
                mailboxes = ctx.mailboxes.iter().map(|mailbox| format!(
                    r#"<option value="{}">{}</option>"#, encode_text(&mailbox.id), encode_text(&mailbox.address)
                )).collect::<String>(),
                first = ctx.mailboxes.first().map(|mailbox| encode_text(&mailbox.id)).unwrap_or_default(),
            ),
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

/// Renders one accessible mailbox's profile, signature, alias, and sharing controls.
#[must_use]
pub fn render_mailbox_detail_page(
    ctx: &ShellContext<'_>,
    mailbox_id: &str,
    address: &str,
    display_name: &str,
    can_manage: bool,
) -> String {
    let management = if can_manage {
        r#"<section class="card settings-section"><header><h2>Sharing</h2><p>Invite people by email and choose their mailbox access.</p></header>
<form id="mailbox-share-form" class="settings-inline"><input class="input" name="email" type="email" placeholder="person@example.com" required><select class="input" name="permission"><option value="read_only">Read only</option><option value="full_access">Write access</option></select><button class="pill-btn primary" type="submit">Add member</button></form><div id="mailbox-sharing-list" class="settings-list"></div></section>"#.to_owned()
    } else {
        String::new()
    };
    let content = format!(
        r#"<main class="pane page-pane settings-workspace"><div class="page-head"><div class="page-head-left"><a class="pill-btn" href="/settings/mailboxes">← Mailboxes</a><h1 class="page-title">{address}</h1></div></div>
<div class="page-scroll"><div id="mailbox-settings-detail" data-mailbox-id="{id}">
<section class="card settings-section"><header><h2>Mailbox identity</h2><p>Change how this mailbox appears to recipients.</p></header>
<form id="mailbox-profile-form" class="settings-stack"><div class="settings-form-row"><label for="mailbox-display-name">Display name</label><input id="mailbox-display-name" class="input" name="display_name" maxlength="80" value="{display_name}" required></div>
<div class="settings-form-row"><label for="mailbox-avatar">Avatar</label><div class="settings-avatar-control"><img id="mailbox-avatar-preview" alt="" hidden><input id="mailbox-avatar" type="file" accept="image/png,image/jpeg,image/webp"><button class="pill-btn" id="mailbox-avatar-remove" type="button">Remove image</button></div></div>
<div class="settings-actions"><span id="mailbox-profile-status" role="status"></span><button class="pill-btn primary" type="submit">Save identity</button></div></form></section>
<section class="card settings-section"><header><h2>Signature</h2><p>Inserted into new messages. Formatting and links are sanitized when saved.</p></header>
<div class="signature-toolbar"><button class="pill-btn" type="button" data-signature-command="bold"><strong>B</strong></button><button class="pill-btn" type="button" data-signature-command="italic"><em>I</em></button><button class="pill-btn" type="button" data-signature-command="createLink">Link</button></div>
<div id="mailbox-signature" class="signature-editor" contenteditable="true" role="textbox" aria-label="Mailbox signature"></div><div class="settings-actions"><span id="mailbox-signature-status" role="status"></span><button class="pill-btn primary" id="mailbox-signature-save" type="button">Save signature</button></div></section>
<section class="card settings-section"><header><h2>Aliases</h2><p>Additional addresses that deliver to this mailbox and can be used when sending.</p></header>
<form id="mailbox-alias-form" class="settings-inline"><input class="input" name="address" type="email" placeholder="alias@example.com" required aria-label="Alias address"><input class="input" name="display_name" placeholder="Display name" aria-label="Display name"><button class="pill-btn" type="submit">Add alias</button></form><div id="mailbox-alias-list" class="settings-list"></div></section>
{management}</div></div></main>"#,
        id = encode_text(mailbox_id),
        address = encode_text(address),
        display_name = encode_text(display_name),
    );
    render_shell_page(ctx, "Mailbox settings", &content)
}
