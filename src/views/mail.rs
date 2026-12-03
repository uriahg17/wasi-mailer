//! Mail list, search, and reader views.

use super::icons::*;
use super::shell::{ShellContext, avatar_tone, format_bytes, initials, render_shell_page};
use crate::repo::{MailboxSummary, MessageDetail, MessageSummary};
use html_escape::encode_text;

fn empty_state(view: &str) -> (&'static str, &'static str) {
    match view {
        "inbox" => ("You're all caught up", "New mail will show up here."),
        "starred" => (
            "No starred emails",
            "Star an email to keep it here for quick access.",
        ),
        "snoozed" => (
            "Nothing snoozed",
            "Snooze an email to hide it from your Inbox until the time you pick. It comes back to the top of your Inbox as unread.",
        ),
        "scheduled" => (
            "Nothing scheduled",
            "Emails you schedule with Send later wait here until they're sent.",
        ),
        "sent" => ("No sent emails", "Emails you send will show up here."),
        "drafts" => (
            "No drafts",
            "Emails you start writing and don't send are saved here.",
        ),
        "archived" | "archive" => (
            "Archive is empty",
            "Archive an email to clear it from your Inbox without deleting it.",
        ),
        "spam" => (
            "No spam",
            "Emails marked as spam go here and are deleted after 30 days.",
        ),
        "trash" => (
            "Trash is empty",
            "Deleted emails stay here for 30 days before they're removed.",
        ),
        _ => (
            "This folder is empty",
            "Move emails here from any list with Move to…",
        ),
    }
}

fn render_empty_state(view: &str) -> String {
    let (title, hint) = empty_state(view);
    let icon = match view {
        "inbox" => ICO_INBOX,
        "starred" => ICO_STAR,
        "snoozed" => ICO_CALENDAR,
        "scheduled" => ICO_CLOCK,
        "sent" => ICO_SEND,
        "drafts" => ICO_FILE,
        "archived" | "archive" => ICO_ARCHIVE,
        "spam" => ICO_SHIELD,
        "trash" => ICO_TRASH,
        _ => ICO_FOLDER,
    };
    format!(r#"<div class="empty-reader">{icon}<strong>{title}</strong><span>{hint}</span></div>"#)
}

fn delivery_status_chip(message: &MessageSummary, banner: bool) -> String {
    let Some(status) = message.delivery_status.as_deref() else {
        return String::new();
    };
    let (label, class) = match status {
        "queued" | "pending" => ("Queued", "queued"),
        "sending" => ("Sending", "sending"),
        "sent" => ("Sent", "sent"),
        "failed" => ("Failed", "failed"),
        _ => return String::new(),
    };
    let wrapper = if banner {
        "delivery-status-banner"
    } else {
        "delivery-status-chip"
    };
    let retry = if status == "failed" {
        format!(
            r#"<button type="button" class="delivery-retry" data-outbound-retry="{}" aria-label="Retry delivery" title="Retry delivery">↻</button>"#,
            encode_text(&message.id)
        )
    } else {
        String::new()
    };
    format!(
        r#"<span class="{wrapper} {class}">{label}{retry}</span>"#,
        class = class
    )
}

fn row_action_buttons(message: &MessageSummary, now: i64) -> (String, bool) {
    let id = encode_text(&message.id);
    let read_act = if message.is_read { "unread" } else { "read" };
    let read_ico = if message.is_read {
        ICO_MAIL
    } else {
        ICO_MAIL_OPEN
    };
    let read_title = if message.is_read {
        "Mark as unread"
    } else {
        "Mark as read"
    };
    let button = |action: &str, title: &str, icon: &str, danger: bool| {
        format!(
            r#"<button type="button" class="ico-btn sm{danger_class}" data-row-act="{action}" data-row-id="{id}" title="{title}" aria-label="{title}">{icon}</button>"#,
            danger_class = if danger { " danger" } else { "" }
        )
    };
    let read = button(read_act, read_title, read_ico, false);
    let snoozed = message.snoozed_until.is_some_and(|until| until > now);
    let starred = snoozed
        || !matches!(
            message.folder_role.as_deref(),
            Some("drafts" | "scheduled" | "spam" | "trash")
        );
    let actions = if snoozed {
        format!(
            "{}{}{}{}",
            button("archive", "Archive", ICO_ARCHIVE, false),
            button("trash", "Delete", ICO_TRASH, true),
            button("unsnooze", "Unsnooze", ICO_UNSNOOZE, false),
            read
        )
    } else {
        match message.folder_role.as_deref() {
            Some("archive") => format!(
                "{}{}{}{}",
                button("inbox", "Move to Inbox", ICO_INBOX, false),
                button("trash", "Delete", ICO_TRASH, true),
                button("spam", "Report spam", ICO_SHIELD, false),
                read
            ),
            Some("sent") => button("trash", "Delete", ICO_TRASH, true),
            Some("drafts" | "scheduled") => button("trash", "Delete", ICO_TRASH, true),
            Some("spam") => format!(
                "{}{}{}",
                button("not_spam", "Not spam", ICO_INBOX, false),
                button("delete_forever", "Delete forever", ICO_TRASH, true),
                read
            ),
            Some("trash") => format!(
                "{}{}{}",
                button("inbox", "Restore", ICO_INBOX, false),
                button("delete_forever", "Delete forever", ICO_TRASH, true),
                read
            ),
            _ => format!(
                "{}{}{}{}{}",
                button("archive", "Archive", ICO_ARCHIVE, false),
                button("trash", "Delete", ICO_TRASH, true),
                button("spam", "Report spam", ICO_SHIELD, false),
                button("snooze", "Snooze", ICO_SNOOZE, false),
                read
            ),
        }
    };
    (actions, starred)
}

fn render_message_rows(
    messages: &[MessageSummary],
    mailboxes: &[MailboxSummary],
    show_mailbox_pill: bool,
    empty_view: Option<&str>,
    empty_msg: &str,
    now: i64,
) -> String {
    if messages.is_empty() {
        if let Some(view) = empty_view {
            return render_empty_state(view);
        }
        return format!(
            r#"<div class="empty-reader"><strong>{empty}</strong></div>"#,
            empty = encode_text(empty_msg)
        );
    }
    let mut rows = String::new();
    for m in messages {
        let unread_cls = if m.is_read { "" } else { " unread" };
        let sender = if m.sender_name.is_empty() {
            m.sender_address.as_str()
        } else {
            m.sender_name.as_str()
        };
        let acct_pill = if show_mailbox_pill {
            mailboxes
                .iter()
                .find(|mb| mb.id == m.mailbox_id)
                .map(|mb| {
                    let short = mb.address.split('@').next().unwrap_or(&mb.address);
                    format!(
                        r#"<span class="msg-acct-dot">{}</span>"#,
                        encode_text(short)
                    )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let att_ico = if m.attachment_count > 0 {
            format!(
                r#"<span class="msg-att-ico" title="{} attachment(s)">{ICO_CLIP}<span>{}</span></span>"#,
                m.attachment_count, m.attachment_count
            )
        } else {
            String::new()
        };
        let thread_count = if m.thread_count > 1 {
            format!(
                r#"<span class="thread-count" title="{} messages">{}</span>"#,
                m.thread_count, m.thread_count
            )
        } else {
            String::new()
        };
        let star_cls = if m.is_starred {
            "star-btn starred"
        } else {
            "star-btn"
        };
        let star_ico = if m.is_starred {
            ICO_STAR_FILL
        } else {
            ICO_STAR
        };
        let (row_actions, show_star) = row_action_buttons(m, now);
        let star_button = if show_star {
            format!(
                r#"<button type="button" class="{star_cls}" data-star-btn="{id}" data-starred="{is_starred}" title="Star" aria-label="Star message">{star_ico}</button>"#,
                id = encode_text(&m.id),
                is_starred = if m.is_starred { "1" } else { "0" },
            )
        } else {
            r#"<span class="star-slot" aria-hidden="true"></span>"#.to_owned()
        };
        let delivery_chip = if m.folder_slug == "sent" {
            delivery_status_chip(m, false)
        } else {
            String::new()
        };
        let open_chip = if m.open_count > 0 {
            format!(
                r#"<span class="tracking-chip">Opened {}×{} </span>"#,
                m.open_count,
                m.last_opened_at
                    .map(|timestamp| format!(r#" · last <time data-ts="{timestamp}"></time>"#))
                    .unwrap_or_default()
            )
        } else {
            String::new()
        };
        let follow_up_chip = if m.follow_up_pending {
            r#"<span class="follow-up-chip">No reply yet</span>"#.to_owned()
        } else {
            String::new()
        };
        let href = if m.folder_slug == "drafts" {
            format!("/compose?draft_id={}", encode_text(&m.id))
        } else {
            format!("/messages/{}", encode_text(&m.id))
        };
        rows.push_str(&format!(
            r#"<div class="msg-row{unread_cls}" data-msg-row="{id}" data-unread="{is_unread}" data-starred="{is_starred}" data-has-att="{has_att}" data-folder-role="{folder_role}" data-snoozed-until="{snoozed_until}">
  <label class="row-check-wrap" title="Select"><input type="checkbox" class="row-check" data-msg-check="{id}" aria-label="Select message"></label>
  {star_button}
  <a class="msg-link" href="{href}" data-live-msg="{id}" data-msg-subject="{subject}">
    <span class="msg-sender-line"><span class="msg-sender">{sender}</span>{acct_pill}{att_ico}</span>
    <span class="msg-subject">{subject}{thread_count}{delivery_chip}{open_chip}{follow_up_chip}</span>
    <span class="msg-snippet">{snippet}</span>
  </a>
  <span class="msg-right">
    <span class="msg-time" data-ts="{ts}"></span>
    <span class="msg-hover-actions">
      {row_actions}
    </span>
  </span>
</div>"#,
            id = encode_text(&m.id),
            is_unread = if m.is_read { "0" } else { "1" },
            is_starred = if m.is_starred { "1" } else { "0" },
            has_att = if m.attachment_count > 0 { "1" } else { "0" },
            folder_role = encode_text(m.folder_role.as_deref().unwrap_or("")),
            snoozed_until = m.snoozed_until.unwrap_or(0),
            star_button = star_button,
            row_actions = row_actions,
            href = href,
            sender = encode_text(sender),
            subject = encode_text(&m.subject),
            thread_count = thread_count,
            delivery_chip = delivery_chip,
            open_chip = open_chip,
            follow_up_chip = follow_up_chip,
            snippet = encode_text(&m.snippet),
            ts = m.received_at,
        ));
    }
    rows
}

fn bulk_button(action: &str, title: &str, icon: &str, danger: bool) -> String {
    format!(
        r#"<button type="button" class="ico-btn sm{danger_class}" data-bulk-act="{action}" title="{title}" aria-label="{title}">{icon}</button>"#,
        danger_class = if danger { " danger" } else { "" }
    )
}

fn render_bulk_actions(view: &str, move_options: &str) -> String {
    let archive = bulk_button("archive", "Archive selected", ICO_ARCHIVE, false);
    let trash = bulk_button("trash", "Delete selected", ICO_TRASH, true);
    let spam = bulk_button("spam", "Report spam", ICO_SHIELD, false);
    let inbox = bulk_button("inbox", "Move to Inbox", ICO_INBOX, false);
    let restore = bulk_button("inbox", "Restore", ICO_INBOX, false);
    let delete_forever = bulk_button("delete_forever", "Delete forever", ICO_TRASH, true);
    let not_spam = bulk_button("not_spam", "Not spam", ICO_INBOX, false);
    let read = bulk_button("read", "Mark as read", ICO_MAIL_OPEN, false);
    let unread = bulk_button("unread", "Mark as unread", ICO_MAIL, false);
    let star = bulk_button("star", "Star selected", ICO_STAR, false);
    let unstar = bulk_button("unstar", "Unstar selected", ICO_STAR_FILL, false);
    let snooze = bulk_button("snooze", "Snooze selected", ICO_SNOOZE, false);
    let unsnooze = bulk_button("unsnooze", "Unsnooze selected", ICO_UNSNOOZE, false);
    let move_action = format!(
        r#"<select class="bulk-move-select" data-bulk-move aria-label="Move selected to folder"><option value="">Move to…</option>{move_options}</select>"#
    );
    match view {
        "spam" => format!("{not_spam}{delete_forever}{read}{unread}"),
        "trash" => format!("{restore}{delete_forever}{read}{unread}"),
        "drafts" | "scheduled" => trash,
        "sent" => format!("{trash}{star}{unstar}"),
        "starred" => format!("{archive}{trash}{spam}{snooze}{move_action}{read}{unread}{unstar}"),
        "archived" | "archive" => {
            format!("{inbox}{trash}{spam}{read}{unread}{star}{unstar}{move_action}")
        }
        "snoozed" => format!("{archive}{trash}{unsnooze}{read}{unread}{star}{unstar}"),
        _ => format!("{archive}{trash}{spam}{snooze}{move_action}{read}{unread}{star}{unstar}"),
    }
}

/// Renders the Linear/Mailflare-style 3-pane Inbox with pagination, filter popover,
/// Gmail multi-select bulk actions, and Seamless Dark Canvas reading pane.
#[must_use]
pub fn render_inbox_page(
    ctx: &ShellContext<'_>,
    active_folder: &str,
    messages: &[MessageSummary],
    total: u64,
    page: u32,
    conversation_view: bool,
    now: i64,
) -> String {
    let show_mb_pill = ctx.active_mailbox_id.is_none() && ctx.mailboxes.len() > 1;
    let rows = render_message_rows(
        messages,
        ctx.mailboxes,
        show_mb_pill,
        Some(active_folder),
        "No messages in this folder.",
        now,
    );
    let folder_notice = if messages.is_empty() {
        ""
    } else {
        match active_folder {
            "spam" => {
                r#"<div class="folder-notice warning"><span>Spam is automatically deleted after 30 days.</span><button type="button" data-empty-view="spam">Empty spam</button></div>"#
            }
            "trash" => {
                r#"<div class="folder-notice warning"><span>Items in Trash are deleted after 30 days.</span><button type="button" data-empty-view="trash">Empty trash</button></div>"#
            }
            _ => "",
        }
    };
    let title_cap = format!(
        "{}{}",
        active_folder
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('I'),
        &active_folder[1..active_folder.len()]
    );
    let per_page: u64 = 50;
    let move_options = ctx
        .folders
        .iter()
        .filter(|folder| folder.system_role.is_none() && folder.slug != active_folder)
        .map(|folder| {
            format!(
                r#"<option value="{}">{}</option>"#,
                encode_text(&folder.slug),
                encode_text(&folder.name)
            )
        })
        .collect::<String>();
    let bulk_actions = render_bulk_actions(active_folder, &move_options);
    let start = if total == 0 {
        0
    } else {
        (u64::from(page.saturating_sub(1))) * per_page + 1
    };
    let end = (start + messages.len() as u64).saturating_sub(1).min(total);
    let conversation_view_attr = if conversation_view {
        " data-conversation-view=\"1\""
    } else {
        ""
    };
    let range_text = if total == 0 {
        "0 of 0".to_owned()
    } else {
        format!("{start}–{end} of {total}")
    };
    let mb_q = ctx
        .active_mailbox_id
        .map(|id| format!("&amp;mailbox_id={}", encode_text(id)))
        .unwrap_or_default();
    let prev_btn = if page > 1 {
        format!(
            r#"<a class="ico-btn sm" href="/inbox?folder={f}&amp;page={p}{mb_q}" title="Previous page" aria-label="Previous page">{ICO_CHEV_L}</a>"#,
            f = encode_text(active_folder),
            p = page - 1
        )
    } else {
        format!(
            r#"<button type="button" class="ico-btn sm" disabled style="opacity:0.35" aria-label="Previous page">{ICO_CHEV_L}</button>"#
        )
    };
    let next_btn = if end < total {
        format!(
            r#"<a class="ico-btn sm" href="/inbox?folder={f}&amp;page={p}{mb_q}" title="Next page" aria-label="Next page">{ICO_CHEV_R}</a>"#,
            f = encode_text(active_folder),
            p = page + 1
        )
    } else {
        format!(
            r#"<button type="button" class="ico-btn sm" disabled style="opacity:0.35" aria-label="Next page">{ICO_CHEV_R}</button>"#
        )
    };

    let content = format!(
        r#"<div class="inbox-split">
  <section class="pane list-pane">
    {folder_notice}
    <div class="list-toolbar">
      <label class="row-check-wrap" title="Select all">
        <input type="checkbox" id="select-all-cb" aria-label="Select all messages">
      </label>
      <div class="toolbar-group" id="toolbar-default">
        <h1 class="toolbar-title">{title}</h1>
        <span class="pagination-meta">{range_text}</span>
        <span class="toolbar-icons">
          {prev_btn}
          {next_btn}
          <button type="button" class="ico-btn sm" id="inbox-filter-btn" title="Filter messages" aria-label="Filter messages">{ICO_FILTER}</button>
        </span>
      </div>
      <div class="toolbar-group" id="toolbar-bulk" style="display:none">
        <span class="bulk-count" id="bulk-count">0 selected</span>
        {bulk_actions}
      </div>
      <div class="filter-popover" id="inbox-filter-popover" role="menu">
        <button type="button" class="filter-opt active" data-inbox-filter="all"><span>All messages</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="unread"><span>Unread only</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="starred"><span>Starred</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="attachments"><span>Has attachments</span></button>
      </div>
    </div>
    <div class="msg-list" id="inbox-msg-list"{conversation_view_attr}>{rows}</div>
  </section>

  <section class="pane reader-pane" id="live-reader" aria-label="Message preview">
    <div class="empty-reader">
      {ICO_MAIL_OPEN}
      <strong>Select a conversation</strong>
      <span>Press ⌘K for commands · ? for shortcuts</span>
    </div>
  </section>
</div>"#,
        title = encode_text(&title_cap),
    );
    render_shell_page(ctx, &title_cap, &content)
}

/// Renders the Search page.
#[must_use]
pub fn render_search_page(
    ctx: &ShellContext<'_>,
    query: &str,
    results: &[MessageSummary],
    total: u64,
    now: i64,
) -> String {
    let rows = render_message_rows(
        results,
        ctx.mailboxes,
        true,
        None,
        if query.trim().is_empty() {
            "Enter keywords to search your mail."
        } else {
            "No matching messages found."
        },
        now,
    );
    let move_options = ctx
        .folders
        .iter()
        .filter(|folder| folder.system_role.is_none())
        .map(|folder| {
            format!(
                r#"<option value="{}">{}</option>"#,
                encode_text(&folder.slug),
                encode_text(&folder.name)
            )
        })
        .collect::<String>();
    let bulk_actions = render_bulk_actions("search", &move_options);
    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Search</h1>
      <span class="count-pill">{total}</span>
    </div>
    <form method="get" action="/search" style="display:flex;gap:8px;flex:1;max-width:460px">
      <input class="input" name="q" type="search" value="{q}" placeholder="Search messages…" aria-label="Search messages">
      <button type="submit" class="ico-btn accent-pill" title="Search">{ICO_SEARCH}</button>
    </form>
  </div>
  <div class="list-toolbar search-list-toolbar">
    <label class="row-check-wrap" title="Select all"><input type="checkbox" id="select-all-cb" aria-label="Select all messages"></label>
    <div class="toolbar-group" id="toolbar-default"><span class="pagination-meta">Search results</span></div>
    <div class="toolbar-group" id="toolbar-bulk" style="display:none"><span class="bulk-count" id="bulk-count">0 selected</span>{bulk_actions}</div>
  </div>
  <div class="msg-list" id="search-results">{rows}</div>
</main>"#,
        q = encode_text(query),
    );
    render_shell_page(ctx, "Search", &content)
}

/// Renders a standalone message view using Seamless Dark Canvas + icon-only action toolbar.
#[must_use]
pub fn render_message_page(
    ctx: &ShellContext<'_>,
    detail: &MessageDetail,
    images_loaded: bool,
    unsubscribe_available: bool,
) -> String {
    let s = &detail.summary;
    let back_href = format!(
        "/inbox?folder={}&amp;mailbox_id={}",
        encode_text(&s.folder_slug),
        encode_text(&s.mailbox_id)
    );
    let sender_name = if s.sender_name.is_empty() {
        s.sender_address.as_str()
    } else {
        s.sender_name.as_str()
    };
    let init = encode_text(&initials(sender_name)).into_owned();
    let tone = avatar_tone(sender_name);

    let privacy_bar = if !images_loaded && detail.blocked_remote_images > 0 {
        format!(
            r#"<div class="privacy-inline">
  {ICO_SHIELD}
  <span><strong>{n}</strong> remote image(s) blocked for privacy.</span>
  <span class="privacy-links">
    <a class="text-link-btn" href="/messages/{id}?images=1">Load once</a>
    <button type="button" class="text-link-btn" data-trust-sender="{sender}">Always trust</button>
  </span>
</div>"#,
            n = detail.blocked_remote_images,
            id = encode_text(&s.id),
            sender = encode_text(&s.sender_address),
        )
    } else {
        String::new()
    };

    let body_html = if let Some(html) = detail
        .body_html_sanitized
        .as_deref()
        .filter(|h| !h.trim().is_empty())
    {
        format!(
            r#"<div class="email-body" data-message-id="{}" data-message-subject="{}">{html}</div>"#,
            encode_text(&s.id),
            encode_text(&s.subject),
        )
    } else {
        let txt = if detail.body_text.trim().is_empty() {
            s.snippet.as_str()
        } else {
            detail.body_text.as_str()
        };
        format!(
            r#"<div class="email-body" data-message-id="{}" data-message-subject="{}"><pre>{}</pre></div>"#,
            encode_text(&s.id),
            encode_text(&s.subject),
            encode_text(txt)
        )
    };

    let mut att_html = String::new();
    if !detail.attachments.is_empty() {
        att_html.push_str(r#"<div class="att-strip">"#);
        for a in &detail.attachments {
            att_html.push_str(&format!(
                r#"<div class="att-pill">
  {ICO_CLIP}
  <span>{name}</span>
  <span class="att-pill-size">{size}</span>
  <button type="button" class="ico-btn sm" data-preview-url="/api/attachments/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview">{ICO_EYE}</button>
  <a class="ico-btn sm" href="/api/attachments/{id}" download title="Download">{ICO_DOWNLOAD}</a>
</div>"#,
                id = encode_text(&a.id),
                name = encode_text(&a.filename),
                size = format_bytes(u64::try_from(a.size_bytes).unwrap_or(0)),
                mime = encode_text(&a.content_type),
            ));
        }
        att_html.push_str("</div>");
    }

    let read_ico = if s.is_read { ICO_MAIL } else { ICO_MAIL_OPEN };
    let delivery_status = if s.folder_slug == "sent" {
        delivery_status_chip(s, true)
    } else {
        String::new()
    };
    let open_tracking_chip = if s.open_count > 0 {
        format!(
            r#"<span class="tracking-chip">Opened {}×{} </span>"#,
            s.open_count,
            s.last_opened_at
                .map(|timestamp| format!(r#" · last <time data-ts="{timestamp}"></time>"#))
                .unwrap_or_default()
        )
    } else {
        String::new()
    };
    let follow_up_chip = if s.follow_up_pending {
        r#"<span class="follow-up-chip">No reply yet</span>"#.to_owned()
    } else {
        String::new()
    };
    let unsubscribe_link = if unsubscribe_available {
        format!(
            r#"<button type="button" class="text-link-btn" data-unsubscribe-msg="{}">Unsubscribe</button>"#,
            encode_text(&s.id)
        )
    } else {
        String::new()
    };
    let status_banner = if s.folder_slug == "spam" {
        format!(
            r#"<div class="message-status-banner spam-banner">{ICO_SHIELD}<span>This message is in Spam.</span><button type="button" data-spam-why data-msg-id="{id}">Why is this spam?</button><button type="button" data-msg-action="not_spam" data-msg-id="{id}">Not spam</button></div>
<dialog id="spam-why-dialog" class="card" style="width:min(520px,calc(100vw - 32px));max-height:80vh;overflow:auto;border:1px solid var(--border);border-radius:16px;background:var(--panel);color:var(--text)">
  <form method="dialog"><div class="settings-actions"><h2>Why is this spam?</h2><button class="pill-btn" type="submit">Close</button></div><div id="spam-why-signals" class="settings-list"></div></form>
</dialog>"#,
            id = encode_text(&s.id)
        )
    } else if let Some(until) = s.snoozed_until {
        format!(
            r#"<div class="message-status-banner snooze-banner">{ICO_UNSNOOZE}<span>Snoozed until <time data-ts="{until}"></time></span><button type="button" data-msg-action="unsnooze" data-msg-id="{id}">Unsnooze</button></div>"#,
            id = encode_text(&s.id)
        )
    } else {
        String::new()
    };
    let content = format!(
        r#"<main class="pane page-pane">
  <div class="reader-toolbar">
    <div class="reader-toolbar-left">
      <a class="ico-btn sm" href="{back_href}" title="Back to folder" aria-label="Back">{ICO_CHEV_L}</a>
      <span class="toolbar-sep"></span>
      <button type="button" class="ico-btn sm" data-msg-action="archive" data-msg-id="{id}" title="Archive" aria-label="Archive">{ICO_ARCHIVE}</button>
      <button type="button" class="ico-btn sm danger" data-msg-action="trash" data-msg-id="{id}" title="Delete" aria-label="Delete">{ICO_TRASH}</button>
      <button type="button" class="ico-btn sm" data-msg-action="toggle-read" data-msg-id="{id}" data-is-read="{is_read}" title="Toggle read" aria-label="Toggle read">{read_ico}</button>
      <span class="toolbar-sep"></span>
      <a class="ico-btn sm" id="reader-reply" href="/compose?reply_to={id}" title="Reply" aria-label="Reply">{ICO_REPLY}</a>
      <button type="button" class="ico-btn sm" data-block-sender-msg="{id}" title="Block sender" aria-label="Block sender">{ICO_SHIELD}</button>
      <button type="button" class="ico-btn sm" data-reader-nav="previous" data-message-id="{id}" data-view="{folder}" title="Previous message" aria-label="Previous message">{ICO_CHEV_L}</button>
      <button type="button" class="ico-btn sm" data-reader-nav="next" data-message-id="{id}" data-view="{folder}" title="Next message" aria-label="Next message">{ICO_CHEV_R}</button>
    </div>
    <div class="reader-toolbar-right">
      <button type="button" class="ico-btn sm" id="ai-open-for-msg" data-msg-id="{id}" data-msg-subject="{subject}" title="Ask AI about this email" aria-label="Ask AI about this email">{ICO_SPARKLE}</button>
      <div class="reader-overflow">
        <button type="button" class="ico-btn sm" data-reader-overflow aria-label="More message actions" title="More actions">···</button>
        <div class="reader-overflow-menu">
          <button type="button" data-original-id="{id}">Show original</button>
          <button type="button" data-auth-id="{id}">Authentication details</button>
          <button type="button" data-msg-action="snooze" data-msg-id="{id}">Snooze</button>
          <button type="button" data-msg-action="spam" data-msg-id="{id}">Report spam</button>
        </div>
      </div>
    </div>
  </div>
  <div class="reader-scroll">
    <h1 class="reader-subject">{subject}</h1>
    {delivery_status}
    {open_tracking_chip}
    {follow_up_chip}
    {status_banner}
    {unsubscribe_link}
    <div class="reader-sender-row">
      <span class="avatar {tone}">{init}</span>
      <div class="reader-sender-meta">
        <div><span class="reader-sender-name">{sender_name}</span><span class="reader-sender-addr">&lt;{from_addr}&gt;</span></div>
        <div class="reader-to-line">to {to_addrs}</div>
      </div>
      <div class="reader-date-actions">
        <span data-ts="{ts}"></span>
      </div>
    </div>
    {privacy_bar}
    <div id="reader-current-body">{body_html}</div>
    <div id="conversation-thread" data-message-id="{id}" hidden></div>
    {att_html}
  </div>
</main>"#,
        id = encode_text(&s.id),
        folder = encode_text(&s.folder_slug),
        is_read = if s.is_read { "1" } else { "0" },
        subject = encode_text(&s.subject),
        open_tracking_chip = open_tracking_chip,
        follow_up_chip = follow_up_chip,
        unsubscribe_link = unsubscribe_link,
        sender_name = encode_text(sender_name),
        from_addr = encode_text(&s.sender_address),
        to_addrs = encode_text(&detail.recipient_addresses),
        ts = s.received_at,
    );
    render_shell_page(ctx, &s.subject, &content)
}
