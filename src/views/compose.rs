//! Composition views.

use super::icons::*;
use super::shell::{ShellContext, render_shell_page};
use crate::repo::MailboxSummary;
use html_escape::encode_text;

/// Prefilled compose form state.
#[derive(Debug, Default)]
pub struct ComposePrefill {
    /// Selected From mailbox ID.
    pub mailbox_id: String,
    /// Selected alias ID, if composing from a mailbox alias.
    pub alias_id: Option<String>,
    /// To recipients.
    pub to: String,
    /// Cc recipients.
    pub cc: String,
    /// Bcc recipients.
    pub bcc: String,
    /// Subject line.
    pub subject: String,
    /// Body text.
    pub body_text: String,
    /// Optional In-Reply-To header.
    pub in_reply_to: Option<String>,
}

/// Alias available as a sender identity during composition.
#[derive(Debug, Clone)]
pub struct ComposeAlias {
    /// Alias identifier.
    pub id: String,
    /// Owning mailbox identifier.
    pub mailbox_id: String,
    /// Sender address.
    pub address: String,
    /// Optional sender display name.
    pub display_name: String,
}

/// Renders the Compose editor.
#[must_use]
pub fn render_compose_page(
    ctx: &ShellContext<'_>,
    sendable_mailboxes: &[MailboxSummary],
    aliases: &[ComposeAlias],
    prefill: &ComposePrefill,
    error: Option<&str>,
) -> String {
    let err_html = match error {
        Some(msg) => format!(
            r#"<div class="alert alert-danger" role="alert">{}</div>"#,
            encode_text(msg)
        ),
        None => String::new(),
    };
    let mut from_opts = String::new();
    for mb in sendable_mailboxes {
        let sel = if mb.id == prefill.mailbox_id && prefill.alias_id.is_none() {
            " selected"
        } else {
            ""
        };
        from_opts.push_str(&format!(
            r#"<option value="{}"{sel}>{}</option>"#,
            encode_text(&mb.id),
            encode_text(&mb.address)
        ));
    }
    for alias in aliases {
        let sel = if prefill.alias_id.as_deref() == Some(alias.id.as_str()) {
            " selected"
        } else {
            ""
        };
        let name = if alias.display_name.is_empty() {
            alias.address.clone()
        } else {
            format!("{} <{}>", alias.display_name, alias.address)
        };
        from_opts.push_str(&format!(
            r#"<option value="alias:{}" data-mailbox-id="{}"{sel}>{}</option>"#,
            encode_text(&alias.id),
            encode_text(&alias.mailbox_id),
            encode_text(&name)
        ));
    }
    let reply_input = prefill
        .in_reply_to
        .as_deref()
        .map(|r| {
            format!(
                r#"<input type="hidden" name="in_reply_to" value="{}">"#,
                encode_text(r)
            )
        })
        .unwrap_or_default();

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <a class="ico-btn sm" href="/inbox" title="Back">{ICO_CHEV_L}</a>
      <h1 class="page-title">New Message</h1>
    </div>
  </div>
  <div class="page-scroll">
    {err_html}
    <form method="post" action="/compose" class="form-stack">
      {reply_input}
      <div><label class="field-label" for="mailbox_id">From</label><select class="select" id="mailbox_id" name="mailbox_id">{from_opts}</select></div>
      <div><label class="field-label" for="to">To</label><input class="input" id="to" name="to" type="text" value="{to}" placeholder="recipient@domain.com" required></div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
        <div><label class="field-label" for="cc">Cc</label><input class="input" id="cc" name="cc" type="text" value="{cc}"></div>
        <div><label class="field-label" for="bcc">Bcc</label><input class="input" id="bcc" name="bcc" type="text" value="{bcc}"></div>
      </div>
      <div><label class="field-label" for="subject">Subject</label><input class="input" id="subject" name="subject" type="text" value="{subject}" required></div>
      <div><label class="field-label" for="body_text">Message</label><textarea class="textarea" id="body_text" name="body_text" required>{body}</textarea></div>
      <div style="display:flex;gap:8px">
        <button type="submit" class="pill-btn primary">{ICO_SEND}<span>Send</span></button>
        <a class="pill-btn" href="/inbox">Discard</a>
      </div>
    </form>
  </div>
</main>"#,
        to = encode_text(&prefill.to),
        cc = encode_text(&prefill.cc),
        bcc = encode_text(&prefill.bcc),
        subject = encode_text(&prefill.subject),
        body = encode_text(&prefill.body_text),
    );
    render_shell_page(ctx, "Compose", &content)
}
