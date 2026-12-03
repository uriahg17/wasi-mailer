//! Shared application-shell views.

use super::icons::*;
use crate::access::UserRole;
use crate::admin::DomainBranding;
use html_escape::encode_text;

pub use super::{ShellContext, format_bytes};

pub(super) fn initials(name: &str) -> String {
    let mut out = String::new();
    for part in name.split_whitespace().take(2) {
        if let Some(ch) = part.chars().next() {
            out.push(ch.to_ascii_uppercase());
        }
    }
    if out.is_empty() { "M".to_owned() } else { out }
}

pub(super) fn avatar_tone(seed: &str) -> &'static str {
    const TONES: [&str; 6] = [
        "av-blue",
        "av-teal",
        "av-indigo",
        "av-amber",
        "av-rose",
        "av-emerald",
    ];
    let sum: usize = seed.bytes().map(usize::from).sum();
    TONES[sum % TONES.len()]
}

fn asset_version() -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in include_bytes!("../../static/app.css")
        .iter()
        .chain(include_bytes!("../../static/app.js").iter())
    {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
fn app_name(branding: Option<&DomainBranding>) -> &str {
    branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("WASI Mailer")
}

fn brand_mark_html(branding: Option<&DomainBranding>) -> String {
    if let Some(url) = branding
        .and_then(|b| b.logo_url.as_deref())
        .filter(|u| !u.trim().is_empty())
    {
        format!(
            r#"<img class="brand-logo" src="{}" alt="">"#,
            encode_text(url)
        )
    } else {
        format!(r#"<span class="brand-mark">{ICO_MAIL}</span>"#)
    }
}

fn render_ai_sidebar() -> String {
    format!(
        r##"<aside class="ai-sidebar" id="ai-sidebar" aria-label="AI Assistant">
  <div class="ai-head">
    <span class="ai-head-title">{ICO_SPARKLE}<span>Assistant</span></span>
    <span class="ai-head-actions">
      <button type="button" class="ico-btn sm" id="ai-history-btn" title="Conversation history" aria-label="Conversation history" aria-expanded="false">{ICO_CLOCK}</button>
      <button type="button" class="ico-btn sm" id="ai-new-chat-btn" title="New chat" aria-label="New chat">{ICO_PLUS}</button>
      <button type="button" class="ico-btn sm" id="ai-expand-btn" title="Expand assistant" aria-label="Expand assistant">{ICO_EXPAND}</button>
      <button type="button" class="ico-btn sm" id="ai-close-btn" title="Close assistant" aria-label="Close assistant">{ICO_X}</button>
    </span>
    <div class="ai-history-popover" id="ai-history-popover" hidden></div>
  </div>
  <div class="ai-body" id="ai-body">
    <div id="ai-empty-state">
      <div class="ai-greeting">How can I help you today?</div>
      <div style="display:flex;flex-direction:column;gap:8px;margin-top:10px">
        <button type="button" class="ai-prompt-card" data-ai-prompt="Summarize this email">
          <span class="ai-prompt-ico">{ICO_FILE}</span>
          <span><div class="ai-prompt-title">Summarize this email</div><div class="ai-prompt-sub">Get the key points</div></span>
        </button>
        <button type="button" class="ai-prompt-card" data-ai-prompt="Suggest a reply">
          <span class="ai-prompt-ico">{ICO_PENCIL}</span>
          <span><div class="ai-prompt-title">Suggest a reply</div><div class="ai-prompt-sub">Create a draft for review</div></span>
        </button>
        <button type="button" class="ai-prompt-card" data-ai-prompt="List action items">
          <span class="ai-prompt-ico">{ICO_CHECKLIST}</span>
          <span><div class="ai-prompt-title">List action items</div><div class="ai-prompt-sub">Find next steps in this email</div></span>
        </button>
      </div>
    </div>
    <div id="ai-messages" style="display:flex;flex-direction:column;gap:10px"></div>
  </div>
  <div class="ai-foot">
    <div class="ai-foot-inner">
      <div class="ai-ctx-pill" id="ai-ctx-pill" style="display:none">
        {ICO_FILE}
        <span class="ai-ctx-label" id="ai-ctx-label">No email selected</span>
        <button type="button" class="ico-btn sm" id="ai-ctx-clear" style="width:18px;height:18px" aria-label="Clear email context">{ICO_X}</button>
      </div>
      <div class="ai-chips" id="ai-chips" aria-live="polite" hidden></div>
      <div class="ai-mention-popover" id="ai-mention-popover" role="listbox" aria-label="Email attachments" hidden></div>
      <form class="ai-input-wrap" id="ai-chat-form">
        <input type="file" id="ai-file-input" multiple accept="image/png,image/jpeg,image/gif,image/webp,application/pdf,.txt,.csv,.md,.json" hidden>
        <button type="button" class="ico-btn sm ai-attach-btn" id="ai-attach-btn" title="Attach files" aria-label="Attach files">{ICO_CLIP}</button>
        <input class="ai-input" id="ai-prompt-input" type="text" placeholder="Enter a prompt here" autocomplete="off" aria-label="Message the assistant" aria-controls="ai-mention-popover" aria-expanded="false">
        <button type="submit" class="ico-btn sm" title="Send" aria-label="Send prompt">{ICO_SEND}</button>
      </form>
    </div>
  </div>
</aside>
<button type="button" class="ai-quote-button" id="ai-quote-btn" aria-label="Add selected text to chat" hidden>{ICO_SPARKLE}<span>Add to chat</span></button>"##
    )
}

fn render_modals() -> &'static str {
    r##"<div class="modal-backdrop" id="palette-modal" aria-hidden="true">
  <div class="modal-card" role="dialog" aria-label="Command palette">
    <div class="modal-head">
      <input class="modal-search-input" id="palette-input" type="text" placeholder="Switch account (@) or run command…" autocomplete="off">
      <span class="kbd">Esc</span>
    </div>
    <div class="modal-results" id="palette-results"></div>
  </div>
</div>
<div class="modal-backdrop" id="step-up-modal" aria-hidden="true">
  <div class="modal-card settings-dialog" role="dialog" aria-labelledby="step-up-title">
    <form id="step-up-form" class="settings-stack">
      <header><h2 id="step-up-title">Confirm it’s you</h2></header>
      <p class="settings-empty">Re-enter your password to continue. If MFA is enabled, enter a current code or recovery code.</p>
      <label class="field-label" for="step-up-password">Password</label>
      <input class="input" id="step-up-password" name="password" type="password" autocomplete="current-password" required>
      <label class="field-label" for="step-up-code">Authenticator or recovery code</label>
      <input class="input" id="step-up-code" name="code" autocomplete="one-time-code">
      <p id="step-up-error" class="alert alert-danger" role="alert" hidden></p>
      <div class="settings-actions"><button class="pill-btn primary" type="submit">Continue</button></div>
    </form>
  </div>
</div>
<div class="modal-backdrop" id="search-modal" aria-hidden="true">
  <div class="modal-card" role="dialog" aria-label="Search mail">
    <div class="modal-head">
      <span class="count-pill" id="search-scope-badge">Current account</span>
      <input class="modal-search-input" id="search-modal-input" type="text" placeholder="Search messages…" autocomplete="off">
      <button type="button" class="ico-btn sm" id="search-scope-toggle" title="Toggle scope">All</button>
    </div>
    <div class="modal-results" id="search-modal-results"></div>
  </div>
</div>
<div class="modal-backdrop" id="folder-create-modal" aria-hidden="true">
  <div class="modal-card folder-modal-card" role="dialog" aria-label="Create folder">
    <form id="folder-create-form">
      <div class="modal-head"><strong>New folder</strong><button type="button" class="ico-btn sm" data-close-modal="folder-create-modal" aria-label="Close">×</button></div>
      <label class="field-label" for="folder-name">Folder name</label>
      <input class="input" id="folder-name" name="name" maxlength="64" required>
      <label class="field-label">Color</label>
      <div class="folder-color-options">
        <label><input type="radio" name="color" value="#22c55e" checked><span style="--folder-color:#22c55e"></span></label>
        <label><input type="radio" name="color" value="#38bdf8"><span style="--folder-color:#38bdf8"></span></label>
        <label><input type="radio" name="color" value="#a78bfa"><span style="--folder-color:#a78bfa"></span></label>
        <label><input type="radio" name="color" value="#f59e0b"><span style="--folder-color:#f59e0b"></span></label>
        <label><input type="radio" name="color" value="#fb7185"><span style="--folder-color:#fb7185"></span></label>
        <label><input type="radio" name="color" value="#94a3b8"><span style="--folder-color:#94a3b8"></span></label>
      </div>
      <button type="submit" class="pill-btn primary">Create folder</button>
    </form>
  </div>
</div>
<div class="modal-backdrop" id="shortcuts-modal" aria-hidden="true">
  <div class="modal-card shortcuts-modal-card" role="dialog" aria-label="Keyboard shortcuts">
    <div class="modal-head"><strong>Keyboard shortcuts</strong><button type="button" class="ico-btn sm" data-close-modal="shortcuts-modal" aria-label="Close">×</button></div>
    <input class="input shortcuts-filter" id="shortcuts-filter" type="search" placeholder="Search shortcuts…" aria-label="Search keyboard shortcuts">
    <div class="shortcut-grid"></div>
    <label class="shortcut-toggle"><input id="shortcuts-enabled" type="checkbox" checked> Enable keyboard shortcuts</label>
  </div>
</div>
<div class="modal-backdrop" id="original-message-modal" aria-hidden="true">
  <div class="modal-card original-message-card" role="dialog" aria-label="Original message">
    <div class="modal-head"><strong>Original message</strong><button type="button" class="ico-btn sm" data-close-modal="original-message-modal" aria-label="Close">×</button></div>
    <pre id="original-message-content">Loading original message…</pre>
  </div>
</div>
<div class="lightbox-backdrop" id="lightbox" aria-hidden="true">
  <div class="lightbox-bar">
    <span id="lightbox-title" style="font-weight:600;font-size:13.5px">Preview</span>
    <span style="display:inline-flex;align-items:center;gap:6px">
      <a class="ico-btn" id="lightbox-download" href="#" download title="Download" style="color:#eceef2">↓</a>
      <button type="button" class="ico-btn" id="lightbox-close" title="Close" style="color:#eceef2">✕</button>
    </span>
  </div>
  <div class="lightbox-stage" id="lightbox-stage"></div>
</div>
<div class="toast" id="toast" role="status" aria-live="polite"></div>"##
}

pub(super) fn render_shell_page(
    ctx: &ShellContext<'_>,
    page_title: &str,
    content_html: &str,
) -> String {
    let brand = app_name(ctx.branding);
    let brand_mark = brand_mark_html(ctx.branding);
    let active_mb = ctx
        .active_mailbox_id
        .and_then(|id| ctx.mailboxes.iter().find(|m| m.id == id));
    let active_mb_label = active_mb
        .map(|m| m.address.as_str())
        .unwrap_or("All Mailboxes");
    let active_mb_id = ctx.active_mailbox_id.unwrap_or("");
    let sidebar_mode = if ctx.active_nav.starts_with("admin:") {
        "admin"
    } else if ctx.active_nav.starts_with("settings:") {
        "settings"
    } else {
        "mail"
    };

    let folder_defs = [
        ("inbox", "/inbox", "Inbox", ICO_INBOX),
        ("starred", "/starred", "Starred", ICO_STAR),
        ("snoozed", "/snoozed", "Snoozed", ICO_CALENDAR),
        ("scheduled", "/scheduled", "Scheduled", ICO_CLOCK),
        ("sent", "/sent", "Sent", ICO_SEND),
        ("drafts", "/drafts", "Drafts", ICO_FILE),
        ("archived", "/archived", "Archive", ICO_ARCHIVE),
        ("spam", "/spam", "Spam", ICO_SHIELD),
        ("trash", "/trash", "Trash", ICO_TRASH),
    ];
    let mut folder_items = String::new();
    for (slug, path, label, ico) in folder_defs {
        let unread: u64 = if slug == "sent" {
            0
        } else {
            ctx.mailboxes
                .iter()
                .filter(|mailbox| {
                    ctx.active_mailbox_id
                        .is_none_or(|mailbox_id| mailbox.id == mailbox_id)
                })
                .map(|mailbox| match slug {
                    "inbox" => mailbox.counts.inbox_unread,
                    "starred" => mailbox.counts.starred,
                    "snoozed" => mailbox.counts.snoozed,
                    "scheduled" => mailbox.counts.scheduled,
                    "drafts" => mailbox.counts.drafts,
                    "archived" => mailbox.counts.archived_unread,
                    "spam" => mailbox.counts.spam_unread,
                    "trash" => mailbox.counts.trash,
                    _ => 0,
                })
                .sum()
        };
        let active_cls = if ctx.active_nav == slug {
            " active"
        } else {
            ""
        };
        let href = if active_mb_id.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?mailbox_id={}", encode_text(active_mb_id))
        };
        let count_key = match slug {
            "inbox" => "inbox_unread",
            "starred" | "snoozed" | "scheduled" | "drafts" | "trash" => slug,
            "archived" => "archived_unread",
            "spam" => "spam_unread",
            _ => "",
        };
        let badge = if slug == "sent" {
            String::new()
        } else {
            format!(
                r#"<span class="nav-badge" data-view-count="{count_key}">{}</span>"#,
                if unread > 0 {
                    unread.to_string()
                } else {
                    String::new()
                }
            )
        };
        folder_items.push_str(&format!(
            r#"<li><a class="nav-link{active_cls}" href="{href}" title="{label}">{ico}<span class="nav-label">{label}</span>{badge}</a></li>"#
        ));
    }
    let custom_items = ctx
        .folders
        .iter()
        .filter(|folder| {
            folder.system_role.is_none()
                && ctx
                    .active_mailbox_id
                    .is_none_or(|mailbox_id| folder.mailbox_id == mailbox_id)
        })
        .map(|folder| {
            let slug = encode_text(&folder.slug);
            let name = encode_text(&folder.name);
            let color = encode_text(folder.color.as_deref().unwrap_or("#94a3b8"));
            let active_cls = if ctx.active_nav == format!("folder:{}", folder.slug) {
                " active"
            } else {
                ""
            };
            let mailbox_query = if active_mb_id.is_empty() {
                format!("?mailbox_id={}", encode_text(&folder.mailbox_id))
            } else {
                String::new()
            };
            let badge = format!(
                r#"<span class="nav-badge" data-folder-count="{slug}">{}</span>"#,
                if folder.unread_count > 0 {
                    folder.unread_count.to_string()
                } else {
                    String::new()
                }
            );
            format!(
                r#"<li class="custom-folder-row" draggable="true" data-folder-id="{}" data-folder-mailbox="{}" data-folder-slug="{slug}">
                  <a class="nav-link{active_cls}" href="/folders/{slug}{mailbox_query}" title="{name}">
                    <span class="folder-dot" style="--folder-color:{color}"></span><span class="nav-label">{name}</span>{badge}
                  </a>
                  <button type="button" class="folder-options" data-folder-options="{}" title="Folder options" aria-label="Folder options">···</button>
                </li>"#,
                encode_text(&folder.id),
                encode_text(&folder.mailbox_id),
                encode_text(&folder.id)
            )
        })
        .collect::<String>();
    let folder_group = format!(
        r#"<div class="nav-section nav-section-actions"><span>Folders</span><button type="button" class="folder-add" data-open-modal="folder-create-modal" title="Create folder" aria-label="Create folder">{ICO_PLUS}</button></div><ul class="nav-list custom-folder-list">{custom_items}</ul>"#
    );

    let ws_link = |slug: &str, href: &str, label: &str, ico: &str| {
        let cls = if ctx.active_nav == slug {
            " active"
        } else {
            ""
        };
        format!(
            r#"<li><a class="nav-link{cls}" href="{href}" title="{label}">{ico}<span class="nav-label">{label}</span></a></li>"#
        )
    };
    let mut ws_items = String::new();
    ws_items.push_str(&ws_link("contacts", "/contacts", "Contacts", ICO_USERS));
    ws_items.push_str(&ws_link("calendar", "/calendar", "Calendar", ICO_CALENDAR));
    ws_items.push_str(&ws_link("drive", "/drive", "Drive", ICO_DRIVE));
    if ctx.user.role == UserRole::Admin {
        ws_items.push_str(&ws_link("admin", "/admin", "Admin", ICO_SHIELD));
    }

    let compose_href = if active_mb_id.is_empty() {
        "/compose".to_owned()
    } else {
        format!("/compose?mailbox_id={}", encode_text(active_mb_id))
    };

    let sidebar_inner = if let Some(admin_slug) = ctx.active_nav.strip_prefix("admin:") {
        type AdminSidebarItem<'a> = (&'a str, &'a str, &'a str, &'a str);
        let groups: &[(&str, &[AdminSidebarItem<'_>])] = &[
            (
                "Workspace",
                &[
                    ("admin", "/admin", "Overview", ICO_GRID),
                    ("general", "/general", "General", ICO_SETTINGS),
                    ("branding", "/branding", "Branding", ICO_PENCIL),
                    ("agent", "/agent", "AI Agent", ICO_SPARKLE),
                ],
            ),
            (
                "Directory & Mail",
                &[
                    ("accounts", "/accounts", "Accounts", ICO_USERS),
                    ("domains", "/domains", "Domains", ICO_SEND),
                    ("mailboxes", "/mailboxes", "Mailboxes", ICO_MAIL),
                    ("routing", "/routing", "Routing", ICO_FILTER),
                    ("spam-filter", "/spam-filter", "Spam Filter", ICO_SHIELD),
                ],
            ),
            (
                "Operations",
                &[
                    ("webhooks", "/webhooks", "Webhooks", ICO_COPY),
                    ("api-keys", "/api-keys", "API Keys", ICO_KB),
                    ("backups", "/backups", "Backups", ICO_ARCHIVE),
                    ("activity", "/activity", "Activity", ICO_LIST),
                    ("audit-logs", "/audit-logs", "Audit Logs", ICO_SHIELD),
                    ("ai-usage", "/ai-usage", "AI Usage", ICO_SPARKLE),
                    ("licenses", "/licenses", "Licenses", ICO_CHECKLIST),
                ],
            ),
        ];
        let mut admin_nav = String::new();
        for (group_name, items) in groups {
            admin_nav.push_str(&format!(
                r#"<div class="nav-section">{group_name}</div><ul class="nav-list">"#
            ));
            for (slug, href, label, ico) in *items {
                let cls = if admin_slug == *slug { " active" } else { "" };
                admin_nav.push_str(&format!(
                    r#"<li><a class="nav-link{cls}" href="{href}" title="{label}">{ico}<span class="nav-label">{label}</span></a></li>"#
                ));
            }
            admin_nav.push_str("</ul>");
        }
        format!(
            r#"<a class="compose-pill" href="/inbox" title="Back to Mail">{ICO_CHEV_L}<span>Back to Mail</span></a>
        <nav aria-label="Admin sections">{admin_nav}</nav>"#
        )
    } else if let Some(settings_slug) = ctx.active_nav.strip_prefix("settings:") {
        let items = [
            ("account", "Account", ICO_USERS),
            ("inbox", "Inbox", ICO_MAIL),
            ("security", "Security", ICO_SHIELD),
            ("api-keys", "API keys", ICO_KB),
            ("app-passwords", "App passwords", ICO_SHIELD),
            ("rules", "Rules", ICO_FILTER),
            ("mailboxes", "Mailboxes", ICO_GRID),
            ("import", "Import", ICO_ARCHIVE),
            ("export", "Export", ICO_DOWNLOAD),
        ];
        let mut settings_nav = String::new();
        for (slug, label, icon) in items {
            let cls = if settings_slug == slug { " active" } else { "" };
            settings_nav.push_str(&format!(
                r#"<li><a class="nav-link{cls}" href="/settings/{slug}" title="{label}">{icon}<span class="nav-label">{label}</span></a></li>"#
            ));
        }
        format!(
            r#"<a class="compose-pill" href="/inbox" title="Back to Mail">{ICO_CHEV_L}<span>Back to Mail</span></a>
        <nav aria-label="Settings sections"><div class="nav-section">Settings</div><ul class="nav-list">{settings_nav}</ul></nav>"#
        )
    } else {
        format!(
            r#"<a class="compose-pill" href="{compose_href}" title="Compose">{ICO_PENCIL}<span>Compose</span></a>
        <nav aria-label="Mailboxes">
          <ul class="nav-list">{folder_items}</ul>
          {folder_group}
          <div class="nav-section">Workspace</div>
          <ul class="nav-list">{ws_items}</ul>
        </nav>"#
        )
    };

    let user_init = encode_text(&initials(&ctx.user.display_name)).into_owned();
    let user_name = encode_text(&ctx.user.display_name).into_owned();
    let user_email = encode_text(&ctx.user.email).into_owned();
    let user_id = encode_text(&ctx.user.id).into_owned();
    let ver = asset_version();
    let ai_sidebar = render_ai_sidebar();

    format!(
        r#"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{title} — {brand}</title>
  <link rel="stylesheet" href="/static/app.css?v={ver}">
</head>
<body data-user-id="{user_id}" data-user-email="{user_email}" data-user-name="{user_name}" data-mailbox-id="{mb_id}" data-mailbox-address="{mb_label}" data-shortcuts="{shortcuts}" data-realtime="{realtime}">
  <div id="nav-progress" class="nav-progress" aria-hidden="true"></div>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <button type="button" class="ico-btn" data-sidebar-toggle title="Toggle sidebar" aria-label="Toggle sidebar">{ICO_MENU}</button>
        <a class="brand-link" href="/inbox">{brand_mark}<span>{brand}</span></a>
      </div>
      <button type="button" class="topbar-search" data-open-search-local title="Search mail (⌘F current, ⇧⌘F all)">
        {ICO_SEARCH}
        <span class="topbar-search-text">Search mail (press / to focus)</span>
        <span class="kbd">&#8984;K</span>
      </button>
      <div class="topbar-right">
        <button type="button" class="ico-btn accent-pill" id="ai-toggle-btn" title="AI Assistant" aria-label="Toggle AI Assistant">{ICO_SPARKLE}</button>
        <button type="button" class="user-avatar-btn" id="user-menu-btn" title="{user_name}" aria-label="Account menu"><img class="user-avatar-image" data-avatar-src="/api/profile/avatar/{user_id}" alt="" hidden><span>{user_init}</span></button>
        <div class="popover-menu" id="user-menu-popover" role="menu">
          <div class="popover-header">
            <div class="popover-name">{user_name}</div>
            <div class="popover-email">{user_email}</div>
          </div>
          <div class="popover-section-label">Appearance</div>
          <div class="popover-theme-row" role="group" aria-label="Theme">
            <button type="button" class="theme-chip" data-set-theme="system">Auto</button>
            <button type="button" class="theme-chip" data-set-theme="light">Light</button>
            <button type="button" class="theme-chip" data-set-theme="dark">Dark</button>
          </div>
          <a class="popover-item" href="/settings/account">{ICO_SETTINGS}<span>Settings</span></a>
          <button type="button" class="popover-item" data-open-palette>{ICO_KB}<span>Command palette</span></button>
          <button type="button" class="popover-item" data-open-shortcuts>{ICO_KB}<span>Keyboard shortcuts</span><kbd>?</kbd></button>
          <form method="post" action="/logout" style="margin:0">
            <button type="submit" class="popover-item danger">{ICO_LOGOUT}<span>Sign out</span></button>
          </form>
        </div>
      </div>
    </header>

    <div class="app-body">
      <div class="drawer-backdrop" id="drawer-backdrop" aria-hidden="true"></div>
      <div class="ai-backdrop" id="ai-backdrop" aria-hidden="true"></div>
      <aside class="sidebar" data-sidebar-mode="{sidebar_mode}">
        {sidebar_inner}
        <div class="sidebar-foot">
          <button type="button" class="shortcuts-trigger" data-open-shortcuts title="Shortcuts (?)">
            <span class="shortcuts-trigger-left">{ICO_KB}<span>Shortcuts</span></span>
            <span class="kbd">?</span>
          </button>
        </div>
      </aside>

      <div class="workspace-area">
        <div class="page-content" data-pjax-content>{content_html}</div>
        {ai_sidebar}
      </div>
    </div>
  </div>
  {modals}
  <script src="/static/app.js?v={ver}" defer></script>
</body>
</html>"#,
        title = encode_text(page_title),
        brand = encode_text(brand),
        mb_id = encode_text(active_mb_id),
        mb_label = encode_text(active_mb_label),
        sidebar_mode = sidebar_mode,
        shortcuts = if ctx.shortcuts_enabled { "on" } else { "off" },
        realtime = if cfg!(feature = "workers") {
            "ws"
        } else {
            "poll"
        },
        modals = render_modals(),
    )
}

/// Renders the minimal centered sign-in page.
#[must_use]
pub fn render_login_page(
    error: Option<&str>,
    signup_open: bool,
    branding: Option<&DomainBranding>,
) -> String {
    let register_link = if signup_open {
        r#"<a href="/register">Create an account</a>"#
    } else {
        ""
    };
    let brand = app_name(branding);
    let brand_mark = brand_mark_html(branding);
    let err_html = match error {
        Some(msg) => format!(
            r#"<div class="alert alert-danger" role="alert">{}</div>"#,
            encode_text(msg)
        ),
        None => String::new(),
    };
    let ver = asset_version();
    format!(
        r#"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Sign in — {brand}</title>
  <link rel="stylesheet" href="/static/app.css?v={ver}">
</head>
<body>
  <main class="login-shell">
    <div class="login-card">
      <div class="login-head">
        <span class="brand-link">{brand_mark}<span>{brand}</span></span>
        <div class="seg-pills">
          <button type="button" class="seg-btn" data-set-theme="light">Light</button>
          <button type="button" class="seg-btn" data-set-theme="dark">Dark</button>
        </div>
      </div>
      <p class="login-sub">Sign in to your mailbox</p>
      {err_html}
      <form method="post" action="/login" class="form-stack">
        <div>
          <label class="field-label" for="email">Email address</label>
          <input class="input" id="email" name="email" type="email" autocomplete="username" placeholder="you@domain.com" required>
        </div>
        <div>
          <label class="field-label" for="password">Password</label>
          <input class="input" id="password" name="password" type="password" autocomplete="current-password" placeholder="Enter your password" required>
        </div>
        <div class="auth-actions">
          <button type="submit" class="pill-btn primary">Sign in</button>
          <button type="button" class="pill-btn" id="login-passkey">Sign in with a passkey</button>
        </div>
      </form>
      <p class="login-sub" id="passkey-login-status" role="status" aria-live="polite"></p>
      <div class="auth-links"><a href="/forgot-password">Forgot password?</a>{register_link}</div>
    </div>
  </main>
  <script src="/static/app.js?v={ver}" defer></script>
</body>
</html>"#,
        brand = encode_text(brand),
    )
}

fn render_public_auth_page(
    title: &str,
    subtitle: &str,
    body: &str,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    render_public_auth_page_with_class(title, subtitle, body, error, branding, "")
}

fn render_public_auth_page_with_class(
    title: &str,
    subtitle: &str,
    body: &str,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
    card_class: &str,
) -> String {
    let brand = app_name(branding);
    let brand_mark = brand_mark_html(branding);
    let feedback = error.map_or_else(String::new, |message| {
        format!(
            r#"<div class="alert alert-danger" role="alert">{}</div>"#,
            encode_text(message)
        )
    });
    let ver = asset_version();
    format!(
        r#"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{title} — {brand}</title>
  <link rel="stylesheet" href="/static/app.css?v={ver}">
</head>
<body>
  <main class="login-shell">
    <section class="login-card {card_class}">
      <div class="login-head">
        <a class="brand-link" href="/login">{brand_mark}<span>{brand}</span></a>
        <div class="seg-pills">
          <button type="button" class="seg-btn" data-set-theme="light">Light</button>
          <button type="button" class="seg-btn" data-set-theme="dark">Dark</button>
        </div>
      </div>
      <p class="login-sub">{subtitle}</p>
      {feedback}
      {body}
    </section>
  </main>
  <script src="/static/app.js?v={ver}" defer></script>
</body>
</html>"#,
        title = encode_text(title),
        brand = encode_text(brand),
        subtitle = encode_text(subtitle),
        card_class = card_class,
    )
}

/// Renders the public account-registration form.
#[must_use]
pub fn render_register_page(
    error: Option<&str>,
    invite_required: bool,
    invite_token: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    let invite_field = if invite_required {
        format!(
            r#"<div><label class="field-label" for="invite-token">Invitation token</label><input class="input" id="invite-token" name="invite_token" autocomplete="one-time-code" value="{}" required></div>"#,
            invite_token.map(encode_text).unwrap_or_default()
        )
    } else {
        String::new()
    };
    let body = format!(
        r#"<form method="post" action="/register" class="form-stack">
  <div><label class="field-label" for="display-name">Display name</label><input class="input" id="display-name" name="display_name" minlength="2" maxlength="80" autocomplete="name" required></div>
  <div><label class="field-label" for="email">Email address</label><input class="input" id="email" name="email" type="email" autocomplete="username" required></div>
  {invite_field}
  <div><label class="field-label" for="password">Password</label><input class="input" id="password" name="password" type="password" minlength="12" autocomplete="new-password" required></div>
  <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Create account</button>
</form>
<div class="auth-links"><a href="/login">Back to sign in</a></div>"#
    );
    render_public_auth_page(
        "Create account",
        "Set up your mailbox",
        &body,
        error,
        branding,
    )
}

/// Renders the notice shown when self-service registration is disabled.
#[must_use]
pub fn render_registration_closed_page(branding: Option<&DomainBranding>) -> String {
    render_public_auth_page(
        "Registration is closed",
        "Ask your administrator for an account or an invitation.",
        r#"<div class="auth-links"><a href="/login">Back to sign in</a></div>"#,
        None,
        branding,
    )
}

/// Renders the first-run administrator form.
#[must_use]
pub fn render_setup_page(error: Option<&str>, branding: Option<&DomainBranding>) -> String {
    render_setup_page_with_values(error, "", "", branding)
}

/// Renders the administrator form while retaining safe, non-password fields.
#[must_use]
pub fn render_setup_page_with_values(
    error: Option<&str>,
    display_name: &str,
    email: &str,
    branding: Option<&DomainBranding>,
) -> String {
    let body = format!(
        r#"{}
<form method="post" action="/setup" class="form-stack">
  <div><label class="field-label" for="display-name">Display name</label><input class="input" id="display-name" name="display_name" value="{}" minlength="2" maxlength="80" autocomplete="name" required></div>
  <div><label class="field-label" for="email">Administrator email</label><input class="input" id="email" name="email" type="email" value="{}" autocomplete="username" required></div>
  <div><label class="field-label" for="password">Password</label><input class="input" id="password" name="password" type="password" minlength="12" autocomplete="new-password" required></div>
  <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Create administrator</button>
</form>"#,
        render_setup_steps(2),
        encode_text(display_name),
        encode_text(email),
    );
    let error = error.map(setup_error_message);
    render_public_auth_page_with_class(
        "First-run setup",
        "Create the primary administrator",
        &body,
        error.as_deref(),
        branding,
        "setup-card",
    )
}

fn setup_error_message(message: &str) -> String {
    let message = [
        "bad request: ",
        "unauthorized: ",
        "forbidden: ",
        "not found: ",
        "conflict: ",
        "internal error: ",
    ]
    .iter()
    .find_map(|prefix| message.strip_prefix(prefix))
    .unwrap_or(message)
    .trim();
    let mut chars = message.chars();
    let mut output = chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>()
    });
    output.extend(chars);
    if !matches!(output.chars().last(), Some('.' | '!' | '?')) {
        output.push('.');
    }
    output
}

/// Renders the first-run system checks and migration preparation step.
#[must_use]
pub fn render_setup_system_page(
    database_connected: bool,
    database_detail: &str,
    pending_migrations: Option<usize>,
    storage_writable: bool,
    secret_configured: bool,
    branding: Option<&DomainBranding>,
) -> String {
    let migration_detail = match pending_migrations {
        Some(0) => "0 migrations pending. All migrations are applied.".to_owned(),
        Some(count) => format!(
            "{count} migration{} pending.",
            if count == 1 { "" } else { "s" }
        ),
        None => "Pending migrations could not be checked.".to_owned(),
    };
    let migration_state = if pending_migrations == Some(0) {
        "Ready"
    } else {
        "Action needed"
    };
    let migration_tone = if pending_migrations == Some(0) {
        "is-good"
    } else {
        "is-blocked"
    };
    let database_state = if database_connected {
        "Connected"
    } else {
        "Unavailable"
    };
    let database_tone = if database_connected {
        "is-good"
    } else {
        "is-blocked"
    };
    let storage_detail = if storage_writable {
        "A temporary object was written, read back, and removed."
    } else {
        "Object storage could not complete a write-and-read check."
    };
    let storage_state = if storage_writable {
        "Writable"
    } else {
        "Unavailable"
    };
    let storage_tone = if storage_writable {
        "is-good"
    } else {
        "is-blocked"
    };
    let secret_detail = if secret_configured {
        "WASI_MAILER_APP_SECRET is set."
    } else {
        "WASI_MAILER_APP_SECRET is unset or empty. Set it before exposing this server publicly."
    };
    let secret_state = if secret_configured {
        "Configured"
    } else {
        "Warning"
    };
    let secret_tone = if secret_configured {
        "is-good"
    } else {
        "is-warning"
    };
    let prepare_button = if pending_migrations != Some(0) {
        r#"<form method="post" action="/setup/prepare" class="setup-action-form">
  <button type="submit" class="pill-btn primary">Prepare database</button>
</form>"#
    } else {
        ""
    };
    let continue_button = if database_connected && pending_migrations == Some(0) && storage_writable
    {
        r#"<a class="pill-btn primary setup-continue" href="/setup/admin">Continue</a>"#
    } else {
        r#"<button type="button" class="pill-btn primary setup-continue" disabled>Continue</button>"#
    };
    let body = format!(
        r#"{}
<ul class="setup-checks">
  <li class="setup-check">
    <div class="setup-check-copy"><strong>Database connected</strong><span>{database_detail}</span></div>
    <span class="setup-state {}">{}</span>
  </li>
  <li class="setup-check">
    <div class="setup-check-copy"><strong>Migrations up to date</strong><span>{}</span></div>
    <span class="setup-state {}">{}</span>
  </li>
  <li class="setup-check">
    <div class="setup-check-copy"><strong>Storage writable</strong><span>{storage_detail}</span></div>
    <span class="setup-state {storage_tone}">{storage_state}</span>
  </li>
  <li class="setup-check">
    <div class="setup-check-copy"><strong>App secret configured</strong><span>{secret_detail}</span></div>
    <span class="setup-state {secret_tone}">{secret_state}</span>
  </li>
</ul>
<div class="setup-actions">{prepare_button}{continue_button}</div>"#,
        render_setup_steps(1),
        database_tone,
        database_state,
        migration_detail,
        migration_tone,
        migration_state,
    );
    render_public_auth_page_with_class(
        "System check",
        "Check the database and storage before creating your administrator.",
        &body,
        None,
        branding,
        "setup-card",
    )
}

/// Renders the first-run domain and mailbox form.
#[must_use]
pub fn render_setup_domain_page(
    hostname: &str,
    local_part: &str,
    display_name: &str,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    let body = format!(
        r#"{}
<form method="post" action="/setup/domain" class="form-stack">
  <div><label class="field-label" for="setup-hostname">Domain hostname</label><input class="input" id="setup-hostname" name="hostname" value="{}" placeholder="example.com" autocomplete="off" required></div>
  <div><label class="field-label" for="setup-local-part">Mailbox address</label><div class="setup-address-field"><input class="input setup-address-input" id="setup-local-part" name="local_part" value="{}" autocomplete="off" required><span class="setup-address-domain" id="setup-domain-suffix" aria-hidden="true">@{}</span></div></div>
  <div><label class="field-label" for="setup-display-name">Mailbox display name</label><input class="input" id="setup-display-name" name="display_name" value="{}" minlength="2" maxlength="80" autocomplete="name" required></div>
  <p class="setup-provider-note">Providers and DNS can be configured later in Admin → Domains.</p>
  <button type="submit" class="pill-btn primary setup-submit">Create domain &amp; mailbox</button>
</form>
<p class="setup-skip"><a href="/inbox">Skip for now</a></p>"#,
        render_setup_steps(3),
        encode_text(hostname),
        encode_text(local_part),
        encode_text(if hostname.trim().is_empty() {
            "example.com"
        } else {
            hostname.trim()
        }),
        encode_text(display_name),
    );
    let error = error.map(setup_error_message);
    render_public_auth_page_with_class(
        "Domain & mailbox",
        "Create your first domain and the mailbox you’ll use to receive mail.",
        &body,
        error.as_deref(),
        branding,
        "setup-card",
    )
}

fn render_setup_steps(active_step: u8) -> String {
    let steps = [
        ("System check", 1),
        ("Admin account", 2),
        ("Domain & mailbox", 3),
    ];
    let mut output = String::from(r#"<nav class="setup-steps" aria-label="Setup progress">"#);
    for (index, (label, step)) in steps.iter().enumerate() {
        if index > 0 {
            output.push_str(r#"<span class="setup-step-separator" aria-hidden="true">·</span>"#);
        }
        let class = if *step == active_step {
            "setup-step is-active"
        } else {
            "setup-step"
        };
        if *step == active_step {
            output.push_str(&format!(
                r#"<span class="{class}" aria-current="step">{step} {label}</span>"#
            ));
        } else {
            output.push_str(&format!(r#"<span class="{class}">{step} {label}</span>"#));
        }
    }
    output.push_str("</nav>");
    output
}

/// Renders the post-registration profile and preference onboarding form.
#[must_use]
pub fn render_onboarding_page(
    display_name: &str,
    time_zone: &str,
    theme: &str,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    let options = [
        "UTC",
        "America/Los_Angeles",
        "America/Denver",
        "America/Chicago",
        "America/New_York",
        "Europe/London",
        "Europe/Paris",
        "Asia/Tokyo",
        "Australia/Sydney",
    ]
    .iter()
    .map(|zone| {
        format!(
            r#"<option value="{zone}"{}>{zone}</option>"#,
            if *zone == time_zone { " selected" } else { "" }
        )
    })
    .collect::<String>();
    let theme_options = ["system", "light", "dark"]
        .iter()
        .map(|value| {
            format!(
                r#"<option value="{value}"{}>{}</option>"#,
                if *value == theme { " selected" } else { "" },
                value[..1].to_uppercase() + &value[1..]
            )
        })
        .collect::<String>();
    let body = format!(
        r#"<form method="post" action="/onboarding" class="form-stack">
  <div><label class="field-label" for="display-name">Display name</label><input class="input" id="display-name" name="display_name" value="{}" minlength="2" maxlength="80" autocomplete="name" required></div>
  <div><label class="field-label" for="time-zone">Time zone</label><select class="input" id="time-zone" name="time_zone">{options}</select></div>
  <div><label class="field-label" for="theme">Theme</label><select class="input" id="theme" name="theme">{theme_options}</select></div>
  <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Continue to inbox</button>
</form>"#,
        encode_text(display_name)
    );
    render_public_auth_page(
        "Welcome",
        "Choose your display name, time zone, and theme",
        &body,
        error,
        branding,
    )
}

/// Renders the enumeration-safe password-reset request form.
#[must_use]
pub fn render_forgot_password_page(
    submitted: bool,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    let notice = if submitted {
        r#"<div class="alert alert-ok" role="status">If the address belongs to an account, we’ll email a reset link.</div>"#
    } else {
        ""
    };
    let body = format!(
        r#"{notice}<form method="post" action="/forgot-password" class="form-stack">
  <div><label class="field-label" for="email">Account email</label><input class="input" id="email" name="email" type="email" autocomplete="email" required></div>
  <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Send reset link</button>
</form>
<div class="auth-links"><a href="/login">Back to sign in</a></div>"#
    );
    render_public_auth_page(
        "Reset password",
        "If the address belongs to an account, we’ll email a reset link",
        &body,
        error,
        branding,
    )
}

/// Renders the one-time password-reset form.
#[must_use]
pub fn render_reset_password_page(
    token: &str,
    error: Option<&str>,
    branding: Option<&DomainBranding>,
) -> String {
    let body = format!(
        r#"<form method="post" action="/reset-password" class="form-stack">
  <input type="hidden" name="token" value="{}">
  <div><label class="field-label" for="password">New password</label><input class="input" id="password" name="password" type="password" minlength="12" autocomplete="new-password" required></div>
  <div><label class="field-label" for="confirm-password">Confirm password</label><input class="input" id="confirm-password" name="confirm_password" type="password" minlength="12" autocomplete="new-password" required></div>
  <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Set new password</button>
</form>"#,
        encode_text(token)
    );
    render_public_auth_page(
        "Choose a new password",
        "Reset your password and sign out other sessions",
        &body,
        error,
        branding,
    )
}
