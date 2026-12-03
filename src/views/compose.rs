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
      <div class="compose-recipient-row">
        <div class="compose-recipient-heading"><label class="field-label" for="to">To</label><div class="compose-recipient-toggles"><button type="button" class="text-link-btn" data-recipient-toggle="cc">Cc</button><button type="button" class="text-link-btn" data-recipient-toggle="bcc">Bcc</button></div></div>
        <div class="compose-recipient-entry"><div id="to-chips" class="compose-chips"></div><input class="input" id="to-entry" type="email" list="contact-suggestions" placeholder="Name or email, then Enter" aria-label="To"></div><input type="hidden" id="to" name="to" value="{to}" required><datalist id="contact-suggestions"></datalist>
      </div>
      <div class="compose-recipient-fields">
        <div id="cc-row"{cc_hidden}><label class="field-label" for="cc">Cc</label><input class="input" id="cc" name="cc" type="text" value="{cc}"></div>
        <div id="bcc-row"{bcc_hidden}><label class="field-label" for="bcc">Bcc</label><input class="input" id="bcc" name="bcc" type="text" value="{bcc}"></div>
      </div>
      <div><label class="field-label" for="subject">Subject</label><input class="input" id="subject" name="subject" type="text" value="{subject}" required></div>
      <section class="compose-editor-card" aria-label="Message editor">
        <div class="compose-toolbar" role="toolbar" aria-label="Text formatting">
          <button type="button" class="ico-btn sm" data-editor-command="bold" aria-label="Bold" title="Bold (⌘B)">{ICO_BOLD}</button>
          <button type="button" class="ico-btn sm" data-editor-command="italic" aria-label="Italic" title="Italic (⌘I)">{ICO_ITALIC}</button>
          <button type="button" class="ico-btn sm" data-editor-command="underline" aria-label="Underline" title="Underline (⌘U)">{ICO_UNDERLINE}</button>
          <button type="button" class="ico-btn sm" data-editor-command="insertUnorderedList" aria-label="Bulleted list" title="Bulleted list">{ICO_LIST_BULLET}</button>
          <button type="button" class="ico-btn sm" data-editor-command="insertOrderedList" aria-label="Numbered list" title="Numbered list">{ICO_LIST_NUMBERED}</button>
          <button type="button" class="ico-btn sm" data-editor-command="createLink" aria-label="Insert link" title="Insert link (⌘K)">{ICO_LINK}</button>
          <button type="button" class="ico-btn sm" data-editor-command="formatBlock" data-editor-value="blockquote" aria-label="Quote" title="Quote">{ICO_QUOTE}</button>
          <button type="button" class="ico-btn sm" data-editor-command="formatBlock" data-editor-value="pre" aria-label="Code" title="Code">{ICO_CODE}</button>
          <button type="button" class="ico-btn sm" id="compose-template-toggle" aria-label="Templates" title="Templates">{ICO_TEMPLATE}</button>
          <button type="button" class="ico-btn sm" id="compose-attach" aria-label="Attach files" title="Attach files">{ICO_PAPERCLIP}</button>
        </div>
        <div id="body_editor" class="compose-editor" contenteditable="true" role="textbox" aria-multiline="true" aria-label="Message body">{safe_body_html}</div>
        <textarea class="textarea compose-fallback-body" id="body_text" name="body_text">{body}</textarea>
        <input type="hidden" id="body_html" name="body_html">
        <div class="compose-attachments"><input id="compose-attachments" type="file" multiple hidden><div id="compose-attachment-list" class="compose-attachment-list" aria-live="polite"></div><div id="compose-dropzone" hidden>Drop files to attach</div></div>
      </section>
      <div class="compose-options">
        <label><input type="checkbox" id="compose-track-opens"> Track opens</label>
        <label for="compose-follow-up">Remind me if no reply
          <select id="compose-follow-up"><option value="">Never</option><option value="1">in 1 day</option><option value="3">in 3 days</option><option value="7">in 7 days</option></select>
        </label>
      </div>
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
        <div class="compose-send-split">
          <button type="submit" class="pill-btn primary compose-send-main" id="compose-send">{ICO_SEND}<span>Send</span></button>
          <button type="button" class="pill-btn primary compose-send-more" id="compose-send-later" aria-label="Send later" title="Send later">{ICO_CHEV_D}</button>
        </div>
        <button type="button" class="ico-btn sm danger" id="compose-discard" aria-label="Discard draft" title="Discard draft">{ICO_TRASH}</button>
        <span class="compose-status" id="compose-status" role="status" aria-live="polite"></span>
      </div>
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
