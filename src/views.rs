//! Server-rendered HTML views for `mail-gol` (Option A: Warm Alabaster & Deep Teal,
//! Crisp Utility typography, responsive 3-pane/mobile shell, Cmd+K palette, dual-scope search,
//! privacy-first opt-in images, and inline Lightbox attachment viewer).

use html_escape::encode_text;

use crate::access::UserRole;
use crate::admin::DomainBranding;
use crate::drive::DriveFile;
use crate::mfa::PasskeyCredential;
use crate::pim::{CalendarEvent, Contact};
use crate::repo::{FolderSummary, MailboxSummary, MessageDetail, MessageSummary, User};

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
}

/// Formats byte counts cleanly (`61 B`, `14.2 KB`, `3.1 MB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_048_576 {
        let kb_tenths = (bytes * 10) / 1_024;
        format!("{}.{} KB", kb_tenths / 10, kb_tenths % 10)
    } else {
        let mb_tenths = (bytes * 10) / 1_048_576;
        format!("{}.{} MB", mb_tenths / 10, mb_tenths % 10)
    }
}

fn friendly_file_type(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "application/pdf" => "PDF",
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" => "Image",
        "text/plain" | "text/markdown" => "Text",
        "text/csv" => "CSV",
        "application/json" => "JSON",
        "application/zip" => "Archive",
        m if m.starts_with("audio/") => "Audio",
        m if m.starts_with("video/") => "Video",
        _ => "File",
    }
}

fn initials(name: &str) -> String {
    let mut out = String::new();
    for part in name.split_whitespace().take(2) {
        if let Some(ch) = part.chars().next() {
            out.push(ch.to_ascii_uppercase());
        }
    }
    if out.is_empty() { "M".to_owned() } else { out }
}

fn branding_style(branding: Option<&DomainBranding>) -> String {
    let Some(b) = branding else {
        return String::new();
    };
    let color = b.accent_color.trim();
    if color.starts_with('#') && (color.len() == 4 || color.len() == 7) {
        format!("<style>:root{{--accent:{};}}</style>", encode_text(color))
    } else {
        String::new()
    }
}

fn app_name(branding: Option<&DomainBranding>) -> &str {
    branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mail-gol")
}

fn render_modals() -> &'static str {
    r##"
<div id="palette-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="Command palette">
  <div class="modal-box">
    <div class="modal-input-row">
      <input id="palette-input" type="text" placeholder="Switch mailbox (@) or run command (>)..." autocomplete="off">
      <span class="kbd">Esc</span>
    </div>
    <div id="palette-results" class="modal-results"></div>
  </div>
</div>

<div id="search-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="Search mail">
  <div class="modal-box">
    <div class="modal-input-row">
      <span id="search-scope-pill" class="pill">All Accounts</span>
      <input id="search-overlay-input" type="search" placeholder="Search messages... (Enter for full results)" autocomplete="off">
      <span class="kbd">Esc</span>
    </div>
    <div id="search-overlay-results" class="modal-results">
      <div class="muted" style="padding:12px">Press Cmd+F for current account or Cmd+Shift+F for all accounts.</div>
    </div>
  </div>
</div>

<div id="lightbox-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="Attachment preview">
  <div class="modal-box lightbox-box">
    <div class="lightbox-head">
      <strong id="lightbox-title">Preview</strong>
      <div style="display:flex;gap:6px;align-items:center">
        <button type="button" id="lightbox-prev" class="icon-btn" aria-label="Previous">Prev</button>
        <button type="button" id="lightbox-next" class="icon-btn" aria-label="Next">Next</button>
        <a id="lightbox-download" class="btn btn-primary" href="#">Download</a>
        <button type="button" class="icon-btn" data-close-modal aria-label="Close">Close</button>
      </div>
    </div>
    <div id="lightbox-body" class="lightbox-body"></div>
  </div>
</div>
"##
}

fn brand_logo_img(branding: Option<&DomainBranding>) -> String {
    match branding
        .and_then(|b| b.logo_url.as_deref())
        .filter(|u| !u.trim().is_empty())
    {
        Some(url) => format!(
            r#"<img class="brand-logo" src="{}" alt="">"#,
            encode_text(url)
        ),
        None => String::new(),
    }
}

fn render_shell_page(
    ctx: &ShellContext<'_>,
    page_title: &str,
    split_layout: bool,
    content_html: &str,
) -> String {
    let brand = app_name(ctx.branding);
    let brand_css = branding_style(ctx.branding);
    let brand_img = brand_logo_img(ctx.branding);
    let active_mb = ctx
        .active_mailbox_id
        .and_then(|id| ctx.mailboxes.iter().find(|m| m.id == id));
    let active_mb_label = active_mb
        .map(|m| m.address.as_str())
        .unwrap_or("All Mailboxes");
    let active_mb_id = ctx.active_mailbox_id.unwrap_or("");

    // Deduplicate folders by slug for the active mailbox scope (fixes double-active sidebar bug!)
    let mut folder_items = String::new();
    for (slug, label) in [
        ("inbox", "Inbox"),
        ("sent", "Sent"),
        ("drafts", "Drafts"),
        ("archive", "Archive"),
        ("trash", "Trash"),
    ] {
        let unread: u64 = ctx
            .folders
            .iter()
            .filter(|f| {
                f.slug == slug && ctx.active_mailbox_id.is_none_or(|mid| f.mailbox_id == mid)
            })
            .map(|f| f.unread_count)
            .sum();
        let active_cls = if ctx.active_nav == slug {
            " active"
        } else {
            ""
        };
        let href = if active_mb_id.is_empty() {
            format!("/inbox?folder={slug}")
        } else {
            format!(
                "/inbox?folder={slug}&amp;mailbox_id={}",
                encode_text(active_mb_id)
            )
        };
        let badge = if unread > 0 {
            format!(r#"<span class="badge">{unread}</span>"#)
        } else {
            String::new()
        };
        folder_items.push_str(&format!(
            r#"<li><a class="nav-link{active_cls}" href="{href}"><span>{label}</span>{badge}</a></li>"#
        ));
    }

    let ws_link = |slug: &str, href: &str, label: &str| {
        let cls = if ctx.active_nav == slug {
            " active"
        } else {
            ""
        };
        format!(r#"<li><a class="nav-link{cls}" href="{href}"><span>{label}</span></a></li>"#)
    };
    let mut ws_items = String::new();
    ws_items.push_str(&ws_link("contacts", "/contacts", "Contacts"));
    ws_items.push_str(&ws_link("calendar", "/calendar", "Calendar"));
    ws_items.push_str(&ws_link("drive", "/drive", "Drive"));
    if ctx.user.role == UserRole::Admin {
        ws_items.push_str(&ws_link("admin", "/admin", "Admin"));
    }

    let compose_href = if active_mb_id.is_empty() {
        "/compose".to_owned()
    } else {
        format!("/compose?mailbox_id={}", encode_text(active_mb_id))
    };

    let shell_cls = if split_layout {
        "shell shell-split"
    } else {
        "shell"
    };

    let nav_active = |k: &str| if ctx.active_nav == k { " active" } else { "" };

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{title} — {brand}</title>
  <link rel="stylesheet" href="/static/app.css">
  {brand_css}
</head>
<body data-mailbox-id="{mb_id}" data-mailbox-address="{mb_label}">
  <div id="nav-progress" class="nav-progress" aria-hidden="true"></div>
  <header class="mobile-bar">
    <button type="button" class="icon-btn" data-drawer-toggle aria-label="Menu">Menu</button>
    <button type="button" class="pill" data-open-palette>{mb_label}</button>
    <button type="button" class="icon-btn" data-open-search-local aria-label="Search">Search</button>
  </header>
  <div class="drawer-backdrop"></div>
  <div class="{shell_cls}">
    <aside class="sidebar">
      <button type="button" class="account-trigger" data-open-palette title="Switch account or run command (Cmd+K)">
        {brand_img}
        <div class="account-meta">
          <div class="account-title">{brand}</div>
          <div class="account-sub">{mb_label}</div>
        </div>
        <span class="kbd">&#8984;K</span>
      </button>

      <a class="compose-btn" href="{compose_href}">Compose</a>

      <nav aria-label="Mailboxes">
        <div class="nav-label">Mail</div>
        <ul class="nav-list">{folder_items}</ul>
        <div class="nav-label" style="margin-top:10px">Workspace</div>
        <ul class="nav-list">{ws_items}</ul>
      </nav>

      <div class="sidebar-footer">
        <div class="theme-bar" role="group" aria-label="Theme">
          <button type="button" class="theme-btn" data-set-theme="system">Auto</button>
          <button type="button" class="theme-btn" data-set-theme="light">Light</button>
          <button type="button" class="theme-btn" data-set-theme="dark">Dark</button>
        </div>
        <div class="user-row">
          <a href="/settings">Settings</a>
          <form method="post" action="/logout" style="margin:0">
            <button type="submit">Sign out</button>
          </form>
        </div>
      </div>
    </aside>
    {content_html}
  </div>

  <a class="fab" href="{compose_href}">Compose</a>
  <nav class="bottom-nav" aria-label="Mobile navigation">
    <a class="{m_mail}" href="/inbox">Mail</a>
    <a class="{m_search}" href="/search">Search</a>
    <a class="{m_cal}" href="/calendar">Calendar</a>
    <a class="{m_more}" href="/settings">More</a>
  </nav>
  {modals}
  <script src="/static/app.js" defer></script>
</body>
</html>"#,
        title = encode_text(page_title),
        brand = encode_text(brand),
        mb_id = encode_text(active_mb_id),
        mb_label = encode_text(active_mb_label),
        m_mail = nav_active("inbox"),
        m_search = nav_active("search"),
        m_cal = nav_active("calendar"),
        m_more = nav_active("settings"),
        modals = render_modals(),
    )
}

/// Renders the minimal centered sign-in page (no pre-filled production credentials, no README tagline).
#[must_use]
pub fn render_login_page(error: Option<&str>, branding: Option<&DomainBranding>) -> String {
    let brand = app_name(branding);
    let brand_css = branding_style(branding);
    let err_html = match error {
        Some(msg) => format!(
            r#"<div class="alert alert-danger" role="alert">{}</div>"#,
            encode_text(msg)
        ),
        None => String::new(),
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Sign in — {brand}</title>
  <link rel="stylesheet" href="/static/app.css">
  {brand_css}
</head>
<body>
  <main class="login-page">
    <div class="card login-card">
      <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:16px">
        <strong style="font-size:1.2rem;letter-spacing:-0.02em">{brand}</strong>
        <div class="theme-bar" style="width:136px">
          <button type="button" class="theme-btn" data-set-theme="system">Auto</button>
          <button type="button" class="theme-btn" data-set-theme="light">Light</button>
          <button type="button" class="theme-btn" data-set-theme="dark">Dark</button>
        </div>
      </div>
      <p class="muted" style="margin:0 0 16px">Sign in to your mailbox</p>
      {err_html}
      <form method="post" action="/login">
        <label for="email">Email address</label>
        <input id="email" name="email" type="email" required autocomplete="username" placeholder="you@domain.com">
        <label for="password">Password</label>
        <input id="password" name="password" type="password" required autocomplete="current-password" placeholder="Enter your password">
        <button type="submit" class="btn btn-primary" style="width:100%;margin-top:4px">Sign in</button>
      </form>
      <div style="margin-top:14px;padding-top:14px;border-top:1px solid var(--border);text-align:center">
        <a class="btn btn-secondary" style="width:100%" href="/settings#security">Sign in with Passkey</a>
      </div>
    </div>
  </main>
  <script src="/static/app.js" defer></script>
</body>
</html>"#,
        brand = encode_text(brand),
    )
}

fn render_message_rows(
    messages: &[MessageSummary],
    mailboxes: &[MailboxSummary],
    show_mailbox_pill: bool,
    show_folder_pill: bool,
    empty_text: &str,
) -> String {
    if messages.is_empty() {
        return format!(
            r#"<div style="padding:36px 20px;text-align:center" class="muted">{}</div>"#,
            encode_text(empty_text)
        );
    }
    let mut rows = String::new();
    for m in messages {
        let unread_cls = if m.is_read { "" } else { " unread" };
        let mb_pill = if show_mailbox_pill {
            let addr = mailboxes
                .iter()
                .find(|mb| mb.id == m.mailbox_id)
                .map(|mb| mb.address.split('@').next().unwrap_or(&mb.address))
                .unwrap_or(&m.mailbox_id);
            format!(r#"<span class="pill">{}</span>"#, encode_text(addr))
        } else {
            String::new()
        };
        let fld_pill = if show_folder_pill {
            format!(
                r#"<span class="pill">{}</span>"#,
                encode_text(&m.folder_slug)
            )
        } else {
            String::new()
        };
        let att_icon = if m.attachment_count > 0 {
            format!(
                r#"<span class="pill" title="{} attachment(s)">&#128206; {}</span>"#,
                m.attachment_count, m.attachment_count
            )
        } else {
            String::new()
        };
        rows.push_str(&format!(
            r#"<a class="msg-row{unread_cls}" href="/messages/{id}" data-message-id="{id}">
  <span class="unread-dot" aria-hidden="true"></span>
  <span class="msg-body">
    <span class="msg-top"><span class="msg-sender">{sender}</span>{mb_pill}{fld_pill}</span>
    <span class="msg-subject">{subject}</span>
    <span class="msg-snippet">{snippet}</span>
  </span>
  <span class="msg-meta">
    <span data-unix-time="{ts}">{ts}</span>
    {att_icon}
  </span>
  <span class="msg-actions">
    <button type="button" class="icon-btn" data-msg-action="archive" data-msg-id="{id}">Archive</button>
    <button type="button" class="icon-btn danger" data-msg-action="trash" data-msg-id="{id}">Trash</button>
  </span>
</a>"#,
            id = encode_text(&m.id),
            sender = encode_text(&m.sender_name),
            subject = encode_text(&m.subject),
            snippet = encode_text(&m.snippet),
            ts = m.received_at,
        ));
    }
    rows
}

/// Renders the adaptive 3-pane Inbox shell (Sidebar | Message List | Live Reading Pane).
#[must_use]
pub fn render_inbox_page(
    ctx: &ShellContext<'_>,
    active_folder: &str,
    messages: &[MessageSummary],
    total: u64,
    page: u32,
) -> String {
    let show_mb_pill = ctx.active_mailbox_id.is_none() && ctx.mailboxes.len() > 1;
    let rows = render_message_rows(
        messages,
        ctx.mailboxes,
        show_mb_pill,
        false,
        "No messages in this folder.",
    );
    let title_cap = format!(
        "{}{}",
        active_folder
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('I'),
        active_folder.get(1..).unwrap_or("")
    );

    let mb_param = ctx
        .active_mailbox_id
        .map(|id| format!("&amp;mailbox_id={}", encode_text(id)))
        .unwrap_or_default();
    let prev_link = if page > 1 {
        format!(
            r#"<a class="icon-btn" href="/inbox?folder={f}&amp;page={p}{mb_param}">Prev</a>"#,
            f = encode_text(active_folder),
            p = page - 1,
        )
    } else {
        String::new()
    };
    let next_link = if u64::from(page) * 50 < total {
        format!(
            r#"<a class="icon-btn" href="/inbox?folder={f}&amp;page={p}{mb_param}">Next</a>"#,
            f = encode_text(active_folder),
            p = page + 1,
        )
    } else {
        String::new()
    };

    let content = format!(
        r#"<section class="pane-list">
  <div class="list-header">
    <h1>{title_cap} <span class="muted tabular" style="font-weight:400">({total})</span></h1>
    <button type="button" class="search-trigger" data-open-search-local>
      <span>Search mail...</span>
      <span class="kbd">&#8984;F</span>
    </button>
  </div>
  <div class="filter-bar">
    <button type="button" class="chip active" data-open-search-local>Current account (&#8984;F)</button>
    <button type="button" class="chip" data-open-search-global>All accounts (&#8679;&#8984;F)</button>
    <span style="margin-left:auto;display:flex;gap:4px">{prev_link}{next_link}</span>
  </div>
  <div class="msg-list">{rows}</div>
</section>
<section id="live-reader" class="pane-reader" aria-label="Message preview">
  <div class="card card-pad" style="text-align:center;padding:48px 24px">
    <strong style="display:block;margin-bottom:6px">Select a message to read</strong>
    <span class="muted">Press <span class="kbd">&#8984;K</span> to switch accounts, <span class="kbd">&#8984;F</span> to search this account, or <span class="kbd">&#8679;&#8984;F</span> for global search.</span>
  </div>
</section>"#
    );

    render_shell_page(ctx, &title_cap, true, &content)
}

/// Renders the dual-scope Search page with account scope chips and `<mark>` highlights.
#[must_use]
pub fn render_search_page(
    ctx: &ShellContext<'_>,
    query: &str,
    results: &[MessageSummary],
    total: u64,
) -> String {
    let rows = render_message_rows(
        results,
        ctx.mailboxes,
        true,
        true,
        if query.trim().is_empty() {
            "Enter keywords to search your mail."
        } else {
            "No matching messages found."
        },
    );

    let mut chips = String::new();
    let all_cls = if ctx.active_mailbox_id.is_none() {
        " active"
    } else {
        ""
    };
    chips.push_str(&format!(
        r#"<a class="chip{all_cls}" href="/search?q={q}">All Accounts</a>"#,
        q = encode_text(query)
    ));
    for mb in ctx.mailboxes {
        let cls = if ctx.active_mailbox_id == Some(mb.id.as_str()) {
            " active"
        } else {
            ""
        };
        chips.push_str(&format!(
            r#"<a class="chip{cls}" href="/search?q={q}&amp;mailbox_id={id}">{addr}</a>"#,
            q = encode_text(query),
            id = encode_text(&mb.id),
            addr = encode_text(&mb.address),
        ));
    }

    let hidden_mb = ctx
        .active_mailbox_id
        .map(|id| {
            format!(
                r#"<input type="hidden" name="mailbox_id" value="{}">"#,
                encode_text(id)
            )
        })
        .unwrap_or_default();

    let content = format!(
        r#"<main class="main">
  <div class="topbar">
    <h1>Search <span class="muted tabular" style="font-weight:400">({total} results)</span></h1>
  </div>
  <form method="get" action="/search" style="display:flex;gap:8px;margin-bottom:12px">
    {hidden_mb}
    <input type="search" name="q" value="{q}" placeholder="Search current mailbox (Cmd+F) or all accounts (Cmd+Shift+F)" style="margin:0;flex:1">
    <button type="submit" class="btn btn-primary">Search</button>
  </form>
  <div class="filter-bar" style="border:1px solid var(--border);border-radius:var(--radius);margin-bottom:14px">{chips}</div>
  <div class="card"><div class="msg-list">{rows}</div></div>
</main>"#,
        q = encode_text(query),
    );
    render_shell_page(ctx, "Search", false, &content)
}

/// Renders a single message detail view with action toolbar, privacy opt-in image banner,
/// Lightbox attachment cards, and inline quick-reply box.
#[must_use]
pub fn render_message_page(
    ctx: &ShellContext<'_>,
    detail: &MessageDetail,
    images_loaded: bool,
) -> String {
    let s = &detail.summary;
    let back_href = format!(
        "/inbox?folder={}&amp;mailbox_id={}",
        encode_text(&s.folder_slug),
        encode_text(&s.mailbox_id)
    );

    let privacy_banner = if !images_loaded && detail.blocked_remote_images > 0 {
        format!(
            r#"<div class="privacy-banner">
  <span><strong>{n}</strong> remote image(s) blocked to protect your privacy.</span>
  <span style="display:flex;gap:6px;flex-wrap:wrap">
    <a class="icon-btn" href="/messages/{id}?images=1">Show images once</a>
    <button type="button" class="icon-btn" data-trust-sender="{sender}">Always trust {sender}</button>
  </span>
</div>"#,
            n = detail.blocked_remote_images,
            id = encode_text(&s.id),
            sender = encode_text(&s.sender_address),
        )
    } else {
        String::new()
    };

    let body_block = match &detail.body_html_sanitized {
        Some(safe_html) => format!(r#"<div class="email-html-box email-prose">{safe_html}</div>"#),
        None => format!(
            r#"<pre class="email-prose" style="white-space:pre-wrap;font-family:inherit">{}</pre>"#,
            encode_text(&detail.body_text)
        ),
    };

    let mut att_html = String::new();
    if !detail.attachments.is_empty() {
        att_html.push_str(r#"<div class="att-grid">"#);
        for a in &detail.attachments {
            let size_u64 = u64::try_from(a.size_bytes.max(0)).unwrap_or(0);
            let inline_url = format!("/api/attachments/{}?disposition=inline", encode_text(&a.id));
            let dl_url = format!("/api/attachments/{}", encode_text(&a.id));
            att_html.push_str(&format!(
                r#"<div class="att-card">
  <span class="pill">{ft}</span>
  <div class="att-card-meta">
    <div class="att-card-name" title="{name}">{name}</div>
    <div class="muted tabular">{size}</div>
  </div>
  <button type="button" class="icon-btn" data-preview-url="{inline_url}" data-download-url="{dl_url}" data-preview-name="{name}" data-preview-type="{ct}" data-preview-size="{size_u64}">Preview</button>
  <a class="icon-btn" href="{dl_url}">Download</a>
</div>"#,
                ft = friendly_file_type(&a.content_type),
                name = encode_text(&a.filename),
                size = format_bytes(size_u64),
                ct = encode_text(&a.content_type),
            ));
        }
        att_html.push_str("</div>");
    }

    let reply_subject = if s.subject.to_ascii_lowercase().starts_with("re:") {
        s.subject.clone()
    } else {
        format!("Re: {}", s.subject)
    };

    let content = format!(
        r#"<main class="main" data-message-sender="{sender_addr}" data-blocked-images="{blocked}">
  <article class="card card-pad">
    <div class="action-toolbar">
      <a class="icon-btn" href="{back_href}">&larr; Back</a>
      <a class="btn btn-primary" href="/compose?reply_to={id}&amp;mailbox_id={mb}">Reply</a>
      <button type="button" class="icon-btn" data-msg-action="archive" data-msg-id="{id}">Archive</button>
      <button type="button" class="icon-btn danger" data-msg-action="trash" data-msg-id="{id}">Trash</button>
      <button type="button" class="icon-btn" data-msg-action="toggle-read" data-msg-id="{id}" data-is-read="{is_read}">{read_label}</button>
    </div>

    <h1 style="margin:0 0 14px;font-size:var(--text-xl);letter-spacing:-0.02em">{subject}</h1>
    <div class="msg-header">
      <div class="avatar" aria-hidden="true">{init}</div>
      <div style="flex:1;min-width:0">
        <div><strong>{sender_name}</strong> <span class="muted">&lt;{sender_addr}&gt;</span></div>
        <div class="muted">To: {to} &middot; <span data-unix-time="{ts}" data-time-style="full">{ts}</span></div>
      </div>
    </div>

    {privacy_banner}
    {body_block}
    {att_html}
  </article>

  <section class="card card-pad">
    <strong style="display:block;margin-bottom:8px;font-size:var(--text-sm)">Quick Reply to {sender_name}</strong>
    <form method="post" action="/compose">
      <input type="hidden" name="mailbox_id" value="{mb}">
      <input type="hidden" name="to" value="{sender_addr}">
      <input type="hidden" name="subject" value="{reply_subj}">
      <textarea name="body_text" rows="4" required placeholder="Write your reply..."></textarea>
      <button type="submit" class="btn btn-primary">Send Reply</button>
    </form>
  </section>
</main>"#,
        id = encode_text(&s.id),
        mb = encode_text(&s.mailbox_id),
        is_read = if s.is_read { "1" } else { "0" },
        read_label = if s.is_read {
            "Mark unread"
        } else {
            "Mark read"
        },
        subject = encode_text(&s.subject),
        init = encode_text(&initials(&s.sender_name)),
        sender_name = encode_text(&s.sender_name),
        sender_addr = encode_text(&s.sender_address),
        to = encode_text(&detail.recipient_addresses),
        ts = s.received_at,
        blocked = detail.blocked_remote_images,
        reply_subj = encode_text(&reply_subject),
    );
    render_shell_page(ctx, &s.subject, false, &content)
}

/// Prefilled compose form state (preserves user input on validation error or reply prefill).
#[derive(Debug, Default)]
pub struct ComposePrefill {
    /// Selected From mailbox ID.
    pub mailbox_id: String,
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

/// Renders the Compose editor with From mailbox selector, Cc/Bcc, and error value preservation.
#[must_use]
pub fn render_compose_page(
    ctx: &ShellContext<'_>,
    sendable_mailboxes: &[MailboxSummary],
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
        let sel = if mb.id == prefill.mailbox_id {
            " selected"
        } else {
            ""
        };
        from_opts.push_str(&format!(
            r#"<option value="{id}"{sel}>{name} &lt;{addr}&gt;</option>"#,
            id = encode_text(&mb.id),
            name = encode_text(&mb.display_name),
            addr = encode_text(&mb.address),
        ));
    }
    let in_reply = prefill
        .in_reply_to
        .as_deref()
        .map(|v| {
            format!(
                r#"<input type="hidden" name="in_reply_to" value="{}">"#,
                encode_text(v)
            )
        })
        .unwrap_or_default();

    let content = format!(
        r#"<main class="main">
  <div class="topbar"><h1>Compose</h1></div>
  <div class="card card-pad">
    {err_html}
    <form method="post" action="/compose">
      {in_reply}
      <label for="mailbox_id">From</label>
      <select id="mailbox_id" name="mailbox_id">{from_opts}</select>
      <label for="to">To</label>
      <input id="to" name="to" type="text" required value="{to}" placeholder="recipient@domain.com">
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
        <div>
          <label for="cc">Cc</label>
          <input id="cc" name="cc" type="text" value="{cc}" placeholder="Optional">
        </div>
        <div>
          <label for="bcc">Bcc</label>
          <input id="bcc" name="bcc" type="text" value="{bcc}" placeholder="Optional">
        </div>
      </div>
      <label for="subject">Subject</label>
      <input id="subject" name="subject" type="text" required value="{subj}" placeholder="Subject">
      <label for="body_text">Message</label>
      <textarea id="body_text" name="body_text" rows="12" placeholder="Write your message...">{body}</textarea>
      <div style="display:flex;gap:8px;justify-content:flex-end">
        <a class="btn btn-secondary" href="/inbox">Cancel</a>
        <button type="submit" class="btn btn-primary">Send Message</button>
      </div>
    </form>
  </div>
</main>"#,
        to = encode_text(&prefill.to),
        cc = encode_text(&prefill.cc),
        bcc = encode_text(&prefill.bcc),
        subj = encode_text(&prefill.subject),
        body = encode_text(&prefill.body_text),
    );
    render_shell_page(ctx, "Compose", false, &content)
}

/// Renders Contacts with primary `+ New Contact` modal, click-to-email, Delete, and demoted vCard export.
#[must_use]
pub fn render_contacts_page(ctx: &ShellContext<'_>, contacts: &[Contact]) -> String {
    let mut rows = String::new();
    for c in contacts {
        let email_cell = match &c.email {
            Some(em) => format!(r#"<a href="/compose?to={e}">{e}</a>"#, e = encode_text(em)),
            None => "—".to_owned(),
        };
        rows.push_str(&format!(
            r#"<tr>
  <td><strong>{name}</strong></td>
  <td>{email_cell}</td>
  <td>{phone}</td>
  <td>{org}</td>
  <td style="text-align:right"><button type="button" class="icon-btn danger" data-delete-url="/api/contacts/{id}">Delete</button></td>
</tr>"#,
            id = encode_text(&c.id),
            name = encode_text(&c.full_name),
            phone = encode_text(c.phone.as_deref().unwrap_or("—")),
            org = encode_text(c.organization.as_deref().unwrap_or("—")),
        ));
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<tr><td colspan="5" class="muted" style="text-align:center;padding:28px">No contacts yet. Click <strong>New Contact</strong> to add one.</td></tr>"#,
        );
    }

    let content = format!(
        r#"<main class="main">
  <div class="topbar">
    <h1>Contacts</h1>
    <div style="display:flex;gap:8px">
      <a class="btn btn-secondary" href="/api/contacts.vcf">Export vCard</a>
      <button type="button" class="btn btn-primary" data-open-modal="contact-modal">+ New Contact</button>
    </div>
  </div>
  <div class="card">
    <table>
      <thead><tr><th>Name</th><th>Email</th><th>Phone</th><th>Organization</th><th></th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>

  <div id="contact-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="New Contact">
    <div class="modal-box">
      <div class="lightbox-head">
        <strong>New Contact</strong>
        <button type="button" class="icon-btn" data-close-modal>Close</button>
      </div>
      <div class="card-pad">
        <form method="post" action="/contacts">
          <label for="c_name">Full name</label>
          <input id="c_name" name="full_name" type="text" required placeholder="Dana Reyes">
          <label for="c_email">Email</label>
          <input id="c_email" name="email" type="email" placeholder="dana@partner.test">
          <label for="c_phone">Phone</label>
          <input id="c_phone" name="phone" type="text" placeholder="+1 555-0100">
          <label for="c_org">Organization</label>
          <input id="c_org" name="organization" type="text" placeholder="Partner Co">
          <label for="c_notes">Notes</label>
          <textarea id="c_notes" name="notes" rows="3"></textarea>
          <button type="submit" class="btn btn-primary" style="width:100%">Save Contact</button>
        </form>
      </div>
    </div>
  </div>
</main>"#
    );
    render_shell_page(ctx, "Contacts", false, &content)
}

/// Renders Calendar Agenda with human-readable local dates (zero Unix epochs!), `+ New Event`, and Delete.
#[must_use]
pub fn render_calendar_page(ctx: &ShellContext<'_>, events: &[CalendarEvent]) -> String {
    let mut rows = String::new();
    for ev in events {
        rows.push_str(&format!(
            r#"<tr>
  <td><strong>{title}</strong></td>
  <td>{loc}</td>
  <td class="tabular"><span data-unix-time="{s}" data-time-style="full">{s}</span> &ndash; <span data-unix-time="{e}" data-time-style="full">{e}</span></td>
  <td style="text-align:right"><button type="button" class="icon-btn danger" data-delete-url="/api/calendar/events/{id}">Delete</button></td>
</tr>"#,
            id = encode_text(&ev.id),
            title = encode_text(&ev.title),
            loc = encode_text(ev.location.as_deref().unwrap_or("—")),
            s = ev.starts_at,
            e = ev.ends_at,
        ));
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:28px">No upcoming events. Click <strong>New Event</strong> to schedule one.</td></tr>"#,
        );
    }

    let content = format!(
        r#"<main class="main">
  <div class="topbar">
    <h1>Calendar</h1>
    <div style="display:flex;gap:8px">
      <a class="btn btn-secondary" href="/api/calendar.ics">Export .ics</a>
      <button type="button" class="btn btn-primary" data-open-modal="event-modal">+ New Event</button>
    </div>
  </div>
  <div class="card">
    <table>
      <thead><tr><th>Event</th><th>Location</th><th>Schedule</th><th></th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>

  <div id="event-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="New Event">
    <div class="modal-box">
      <div class="lightbox-head">
        <strong>New Event</strong>
        <button type="button" class="icon-btn" data-close-modal>Close</button>
      </div>
      <div class="card-pad">
        <form id="calendar-create-form">
          <label for="ev_title">Title</label>
          <input id="ev_title" name="title" type="text" required placeholder="Weekly sync">
          <label for="ev_loc">Location</label>
          <input id="ev_loc" name="location" type="text" placeholder="Room 4 or video link">
          <label for="ev_start">Starts</label>
          <input id="ev_start" name="starts_at" type="datetime-local" required>
          <label for="ev_end">Ends</label>
          <input id="ev_end" name="ends_at" type="datetime-local" required>
          <label for="ev_desc">Description</label>
          <textarea id="ev_desc" name="description" rows="3"></textarea>
          <button type="submit" class="btn btn-primary" style="width:100%">Create Event</button>
        </form>
      </div>
    </div>
  </div>
</main>"#
    );
    render_shell_page(ctx, "Calendar", false, &content)
}

/// Renders Drive with drag-and-drop upload, shared Lightbox preview, friendly type badges, and Delete.
#[must_use]
pub fn render_drive_page(ctx: &ShellContext<'_>, files: &[DriveFile]) -> String {
    let mut rows = String::new();
    for f in files {
        let inline_url = format!("/api/drive/files/{}?disposition=inline", encode_text(&f.id));
        let dl_url = format!("/api/drive/files/{}", encode_text(&f.id));
        rows.push_str(&format!(
            r#"<tr>
  <td><strong>{name}</strong></td>
  <td><span class="pill" title="{ct}">{ft}</span></td>
  <td class="tabular">{size}</td>
  <td style="text-align:right;display:flex;gap:6px;justify-content:flex-end">
    <button type="button" class="icon-btn" data-preview-url="{inline_url}" data-download-url="{dl_url}" data-preview-name="{name}" data-preview-type="{ct}" data-preview-size="{raw_size}">Preview</button>
    <a class="icon-btn" href="{dl_url}">Download</a>
    <button type="button" class="icon-btn danger" data-delete-url="/api/drive/files/{id}">Delete</button>
  </td>
</tr>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            ct = encode_text(&f.content_type),
            ft = friendly_file_type(&f.content_type),
            size = format_bytes(f.size_bytes),
            raw_size = f.size_bytes,
        ));
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:28px">No files yet. Drop files above or click to upload.</td></tr>"#,
        );
    }

    let content = format!(
        r#"<main class="main">
  <div class="topbar"><h1>Drive</h1></div>
  <div id="drive-dropzone" class="dropzone">
    <strong>Drop files here or click to upload</strong>
    <div class="muted" style="margin-top:4px">Up to 10 MB per file &middot; Instant preview for images, PDF, text, JSON, CSV</div>
    <input id="drive-file-input" type="file" multiple style="display:none">
  </div>
  <div class="card">
    <table>
      <thead><tr><th>Name</th><th>Type</th><th>Size</th><th></th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</main>"#
    );
    render_shell_page(ctx, "Drive", false, &content)
}

/// Renders the 4-Tab Admin Console (Users, Branding, Backup/Data).
#[must_use]
pub fn render_admin_page(
    ctx: &ShellContext<'_>,
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    let mut rows = String::new();
    for u in users {
        let role_label = if u.role == UserRole::Admin {
            "Admin"
        } else {
            "Member"
        };
        let status = if u.disabled { "Disabled" } else { "Active" };
        rows.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td>{}</td><td><span class=\"pill\">{}</span></td><td><span class=\"pill\">{}</span></td></tr>",
            encode_text(&u.display_name),
            encode_text(&u.email),
            role_label,
            status,
        ));
    }
    let cur_name = app_name(branding);
    let cur_accent = branding
        .map(|b| b.accent_color.as_str())
        .unwrap_or("#0F766E");
    let cur_logo = branding.and_then(|b| b.logo_url.as_deref()).unwrap_or("");
    let logo_preview = if cur_logo.is_empty() {
        encode_text(&initials(cur_name)).into_owned()
    } else {
        format!(
            r#"<img src="{}" alt="Workspace logo">"#,
            encode_text(cur_logo)
        )
    };

    let content = format!(
        r#"<main class="main" data-tabs>
  <div class="topbar">
    <h1>Admin</h1>
    <button type="button" class="btn btn-primary" data-open-modal="user-modal">+ Create User</button>
  </div>
  <div class="tabs" role="tablist">
    <button type="button" class="tab-btn active" data-tab-target="tab-users">Users ({user_count})</button>
    <button type="button" class="tab-btn" data-tab-target="tab-branding">Domain Branding</button>
    <button type="button" class="tab-btn" data-tab-target="tab-backup">Backup &amp; Data</button>
  </div>

  <section id="tab-users" class="tab-panel active">
    <div class="card">
      <table>
        <thead><tr><th>Name</th><th>Email</th><th>Role</th><th>Status</th></tr></thead>
        <tbody>{rows}</tbody>
      </table>
    </div>
  </section>

  <section id="tab-branding" class="tab-panel">
    <div class="card card-pad">
      <label>Workspace Logo (PNG, JPG, WebP, or GIF &middot; max 2 MB)</label>
      <div class="logo-upload-row">
        <div class="logo-preview" id="admin-logo-preview">{logo_preview}</div>
        <div style="display:flex;flex-direction:column;gap:6px">
          <input id="admin-logo-input" type="file" accept="image/png,image/jpeg,image/webp,image/gif" style="display:none">
          <div style="display:flex;gap:8px;align-items:center">
            <button type="button" id="admin-logo-btn" class="btn btn-secondary">Upload Logo</button>
            <span id="admin-logo-status" class="muted"></span>
          </div>
        </div>
      </div>

      <form id="admin-branding-form">
        <label for="b_name">App Name</label>
        <input id="b_name" name="app_name" type="text" required value="{cur_name}">
        <label for="b_color">Accent Color (applied live to workspace)</label>
        <input id="b_color" name="accent_color" type="color" value="{cur_accent}" style="height:42px;max-width:120px">
        <input id="b_logo_hidden" name="logo_url" type="hidden" value="{cur_logo}">
        <button type="submit" class="btn btn-primary">Save Branding</button>
      </form>
    </div>
  </section>

  <section id="tab-backup" class="tab-panel">
    <div class="card card-pad">
      <h2 style="margin-top:0;font-size:var(--text-lg)">Tenant Backup</h2>
      <p class="muted">Export all domains, users, mailboxes, folders, messages, branding, and contacts as JSON.</p>
      <a class="btn btn-secondary" href="/api/admin/backup/export">Download JSON Backup</a>
    </div>
  </section>

  <div id="user-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-label="Create User">
    <div class="modal-box">
      <div class="lightbox-head">
        <strong>Create User</strong>
        <button type="button" class="icon-btn" data-close-modal>Close</button>
      </div>
      <div class="card-pad">
        <form id="admin-create-user-form">
          <label for="u_email">Email</label>
          <input id="u_email" name="email" type="email" required placeholder="newuser@example.test">
          <label for="u_name">Display Name</label>
          <input id="u_name" name="display_name" type="text" required placeholder="Jordan Lee">
          <label for="u_pw">Password (leave blank for Passkey-only)</label>
          <input id="u_pw" name="password" type="password">
          <label for="u_role">Role</label>
          <select id="u_role" name="role">
            <option value="member">Member</option>
            <option value="admin">Admin</option>
          </select>
          <button type="submit" class="btn btn-primary" style="width:100%">Create User &amp; Mailbox</button>
        </form>
      </div>
    </div>
  </div>
</main>"#,
        user_count = users.len(),
        cur_name = encode_text(cur_name),
        cur_accent = encode_text(cur_accent),
        cur_logo = encode_text(cur_logo),
    );
    render_shell_page(ctx, "Admin", false, &content)
}

/// Renders the new `/settings` page (Appearance, Privacy/Trusted Senders, Security TOTP + Passkeys).
#[must_use]
pub fn render_settings_page(ctx: &ShellContext<'_>, passkeys: &[PasskeyCredential]) -> String {
    let mut pk_rows = String::new();
    for pk in passkeys {
        pk_rows.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td class=\"muted\">{}</td><td class=\"tabular\">{}</td></tr>",
            encode_text(&pk.label),
            encode_text(&pk.credential_id),
            pk.sign_count,
        ));
    }
    if pk_rows.is_empty() {
        pk_rows
            .push_str(r#"<tr><td colspan="3" class="muted">No passkeys registered yet.</td></tr>"#);
    }

    let content = format!(
        r#"<main class="main" data-tabs>
  <div class="topbar"><h1>Settings</h1></div>
  <div class="tabs" role="tablist">
    <button type="button" class="tab-btn active" data-tab-target="s-appearance">Appearance</button>
    <button type="button" class="tab-btn" data-tab-target="s-privacy">Privacy</button>
    <button type="button" class="tab-btn" data-tab-target="s-security" id="security">Security</button>
  </div>

  <section id="s-appearance" class="tab-panel active">
    <div class="card card-pad">
      <h2 style="margin-top:0;font-size:var(--text-lg)">Theme</h2>
      <div class="theme-bar" style="max-width:260px;margin-bottom:18px">
        <button type="button" class="theme-btn" data-set-theme="system">System</button>
        <button type="button" class="theme-btn" data-set-theme="light">Light</button>
        <button type="button" class="theme-btn" data-set-theme="dark">Dark</button>
      </div>
      <h2 style="margin-top:0;font-size:var(--text-lg)">Inbox Density</h2>
      <div class="theme-bar" style="max-width:260px;grid-template-columns:1fr 1fr">
        <button type="button" class="theme-btn" data-set-density="comfortable">Comfortable</button>
        <button type="button" class="theme-btn" data-set-density="compact">Compact</button>
      </div>
    </div>
  </section>

  <section id="s-privacy" class="tab-panel">
    <div class="card card-pad">
      <h2 style="margin-top:0;font-size:var(--text-lg)">Remote Images</h2>
      <p class="muted">Remote images are blocked by default to prevent tracking pixels. Trusted senders below load images automatically.</p>
      <div id="trusted-senders-list"></div>
    </div>
  </section>

  <section id="s-security" class="tab-panel">
    <div class="card card-pad">
      <h2 style="margin-top:0;font-size:var(--text-lg)">Passkeys</h2>
      <table>
        <thead><tr><th>Label</th><th>Credential ID</th><th>Sign Count</th></tr></thead>
        <tbody>{pk_rows}</tbody>
      </table>
    </div>
  </section>
</main>"#
    );
    render_shell_page(ctx, "Settings", false, &content)
}
