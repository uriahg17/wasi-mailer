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
    /// Sanitized rich-text body.
    pub body_html: String,
    /// Existing autosaved draft identifier.
    pub draft_id: Option<String>,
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
    let draft_input = prefill
        .draft_id
        .as_deref()
        .map(|id| {
            format!(
                r#"<input type="hidden" id="draft_id" value="{}">"#,
                encode_text(id)
            )
        })
        .unwrap_or_default();
    let safe_body_html = crate::sanitize::sanitize_email_html(&prefill.body_html, false);
    let cc_hidden = if prefill.cc.is_empty() { " hidden" } else { "" };
    let bcc_hidden = if prefill.bcc.is_empty() {
        " hidden"
    } else {
        ""
    };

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
    <form method="post" action="/compose" class="form-stack compose-form" id="compose-form">
      {reply_input}
      {draft_input}
      <div><label class="field-label" for="mailbox_id">From</label><select class="select" id="mailbox_id" name="mailbox_id">{from_opts}</select></div>
      <div class="compose-recipient-row"><label class="field-label" for="to">To</label><div class="compose-recipient-entry"><div id="to-chips" class="compose-chips"></div><input class="input" id="to-entry" type="email" list="contact-suggestions" placeholder="Name or email, then Enter"></div><input type="hidden" id="to" name="to" value="{to}" required><datalist id="contact-suggestions"></datalist></div>
      <div class="compose-recipient-toggles"><button type="button" class="text-btn" data-recipient-toggle="cc">Cc</button><button type="button" class="text-btn" data-recipient-toggle="bcc">Bcc</button></div>
      <div class="compose-recipient-fields">
        <div id="cc-row"{cc_hidden}><label class="field-label" for="cc">Cc</label><input class="input" id="cc" name="cc" type="text" value="{cc}"></div>
        <div id="bcc-row"{bcc_hidden}><label class="field-label" for="bcc">Bcc</label><input class="input" id="bcc" name="bcc" type="text" value="{bcc}"></div>
      </div>
      <div><label class="field-label" for="subject">Subject</label><input class="input" id="subject" name="subject" type="text" value="{subject}" required></div>
      <section class="compose-editor-card" aria-label="Message editor">
        <div class="compose-toolbar" role="toolbar" aria-label="Text formatting">
          <button type="button" data-editor-command="bold" aria-label="Bold"><strong>B</strong></button>
          <button type="button" data-editor-command="italic" aria-label="Italic"><em>I</em></button>
          <button type="button" data-editor-command="underline" aria-label="Underline"><u>U</u></button>
          <button type="button" data-editor-command="insertUnorderedList" aria-label="Bulleted list">• List</button>
          <button type="button" data-editor-command="insertOrderedList" aria-label="Numbered list">1. List</button>
          <button type="button" data-editor-command="createLink" aria-label="Insert link">Link</button>
          <button type="button" data-editor-command="formatBlock" data-editor-value="blockquote" aria-label="Quote">Quote</button>
          <button type="button" data-editor-command="formatBlock" data-editor-value="pre" aria-label="Code">Code</button>
          <button type="button" id="compose-template-toggle">Templates</button>
        </div>
        <div id="body_editor" class="compose-editor" contenteditable="true" role="textbox" aria-multiline="true" aria-label="Message body">{safe_body_html}</div>
        <textarea class="textarea compose-fallback-body" id="body_text" name="body_text">{body}</textarea>
        <input type="hidden" id="body_html" name="body_html">
        <div class="compose-attachments"><label class="text-btn" for="compose-attachments">Attach files</label><input id="compose-attachments" type="file" multiple><div id="compose-attachment-list" aria-live="polite"></div><div id="compose-dropzone">Drop attachments here · Paste images to insert inline</div></div>
      </section>
      <div class="compose-popover" id="template-popover" hidden>
        <div class="compose-popover-head"><strong>Templates</strong><button type="button" class="ico-btn sm" data-popover-close="template-popover" aria-label="Close templates">×</button></div>
        <div id="template-list"></div>
        <div class="compose-template-save"><input class="input" id="template-name" placeholder="Template name"><button type="button" class="pill-btn" id="template-save">Save current as template</button></div>
      </div>
      <div class="compose-popover" id="send-later-popover" hidden>
        <div class="compose-popover-head"><strong>Send later</strong><button type="button" class="ico-btn sm" data-popover-close="send-later-popover" aria-label="Close send later">×</button></div>
        <button type="button" class="text-btn" data-send-delay="3600">In 1 hour</button>
        <button type="button" class="text-btn" data-send-delay="tomorrow">Tomorrow morning</button>
        <button type="button" class="text-btn" data-send-delay="604800">Next week</button>
        <label class="field-label" for="send-later-custom">Choose date and time</label><input class="input" id="send-later-custom" type="datetime-local">
        <button type="button" class="pill-btn primary" id="send-later-confirm">Schedule send</button>
      </div>
      <input type="hidden" id="send_at" name="send_at">
      <div class="compose-actions">
        <button type="submit" class="pill-btn primary" id="compose-send">{ICO_SEND}<span>Send</span></button>
        <button type="button" class="pill-btn" id="compose-send-later">Send later</button>
        <a class="pill-btn" href="/inbox">Discard</a>
      </div>
      <div class="compose-status" id="compose-status" role="status" aria-live="polite"></div>
    </form>
  </div>
</main>"#,
        to = encode_text(&prefill.to),
        cc = encode_text(&prefill.cc),
        bcc = encode_text(&prefill.bcc),
        subject = encode_text(&prefill.subject),
        body = encode_text(&prefill.body_text),
        cc_hidden = cc_hidden,
        bcc_hidden = bcc_hidden,
    );
    render_shell_page(ctx, "Compose", &content)
}
