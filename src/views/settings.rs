//! User settings views.

use super::shell::{ShellContext, render_shell_page};
use crate::mfa::PasskeyCredential;
use html_escape::encode_text;

/// Renders the User Settings page.
#[must_use]
pub fn render_settings_page(ctx: &ShellContext<'_>, passkeys: &[PasskeyCredential]) -> String {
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
    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left"><h1 class="page-title">Settings</h1></div>
  </div>
  <div class="page-scroll">
    <div class="card">
      <h2>Appearance</h2>
      <div class="seg-pills">
        <button type="button" class="seg-btn" data-set-theme="system">Auto</button>
        <button type="button" class="seg-btn" data-set-theme="light">Light</button>
        <button type="button" class="seg-btn" data-set-theme="dark">Dark</button>
      </div>
    </div>
    <div class="card" id="security">
      <h2>Security &amp; Passkeys</h2>
      {pk_html}
    </div>
  </div>
</main>"#,
    );
    render_shell_page(ctx, "Settings", &content)
}
