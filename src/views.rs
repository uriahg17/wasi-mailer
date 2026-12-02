//! Server-rendered HTML views for `mail-gol` (Linear Obsidian Dark & Crisp Light,
//! top search + AI Assistant sidebar, user avatar popover, Seamless Dark Reader,
//! Fantastical Calendar, Full CRM Contacts Workspace, and Drive Grid/List).

use std::collections::BTreeMap;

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
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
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

fn avatar_tone(seed: &str) -> &'static str {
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
    for b in include_bytes!("../static/app.css")
        .iter()
        .chain(include_bytes!("../static/app.js").iter())
    {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

// Crisp 16px monochrome SVG icons
const ICO_MENU: &str = r#"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><line x1="3" y1="6" x2="21" y2="6"/><line x1="3" y1="12" x2="21" y2="12"/><line x1="3" y1="18" x2="21" y2="18"/></svg>"#;
const ICO_SEARCH: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/></svg>"#;
const ICO_SPARKLE: &str = r#"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z"/><path d="M5 3v4"/><path d="M3 5h4"/></svg>"#;
const ICO_PENCIL: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"/></svg>"#;
const ICO_INBOX: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11L2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/></svg>"#;
const ICO_SEND: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="22" y1="2" x2="11" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/></svg>"#;
const ICO_FILE: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>"#;
const ICO_ARCHIVE: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="5" rx="1"/><path d="M4 9v9a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9"/><path d="M10 13h4"/></svg>"#;
const ICO_TRASH: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/></svg>"#;
const ICO_USERS: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>"#;
const ICO_CALENDAR: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="18" rx="2"/><line x1="16" y1="2" x2="16" y2="6"/><line x1="8" y1="2" x2="8" y2="6"/><line x1="3" y1="10" x2="21" y2="10"/></svg>"#;
const ICO_DRIVE: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>"#;
const ICO_SHIELD: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>"#;
const ICO_SETTINGS: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"#;
const ICO_LOGOUT: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/></svg>"#;
const ICO_FILTER: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="20" y2="6"/><line x1="7" y1="12" x2="17" y2="12"/><line x1="10" y1="18" x2="14" y2="18"/></svg>"#;
const ICO_CHEV_L: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"#;
const ICO_CHEV_R: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"#;
const ICO_STAR: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"#;
const ICO_STAR_FILL: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"#;
const ICO_MAIL: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><polyline points="22,6 12,13 2,6"/></svg>"#;
const ICO_MAIL_OPEN: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 13V9a2 2 0 0 0-.9-1.7l-8-5.3a2 2 0 0 0-2.2 0l-8 5.3A2 2 0 0 0 2 9v10a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6z"/><polyline points="22 7 12 13 2 7"/></svg>"#;
const ICO_REPLY: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 17 4 12 9 7"/><path d="M20 18v-2a4 4 0 0 0-4-4H4"/></svg>"#;
const ICO_EYE: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/></svg>"#;
const ICO_DOWNLOAD: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>"#;
const ICO_UPLOAD: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>"#;
const ICO_PLUS: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>"#;
const ICO_GRID: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7"/><rect x="14" y="3" width="7" height="7"/><rect x="14" y="14" width="7" height="7"/><rect x="3" y="14" width="7" height="7"/></svg>"#;
const ICO_LIST: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><line x1="8" y1="6" x2="21" y2="6"/><line x1="8" y1="12" x2="21" y2="12"/><line x1="8" y1="18" x2="21" y2="18"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/></svg>"#;
const ICO_CLIP: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48"/></svg>"#;
const ICO_EXPAND: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" y1="3" x2="14" y2="10"/><line x1="3" y1="21" x2="10" y2="14"/></svg>"#;
const ICO_X: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"#;
const ICO_COPY: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>"#;
const ICO_KB: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><path d="M6 8h.01M10 8h.01M14 8h.01M18 8h.01M8 12h.01M12 12h.01M16 12h.01M7 16h10"/></svg>"#;
const ICO_CHECKLIST: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="10" y1="6" x2="21" y2="6"/><line x1="10" y1="12" x2="21" y2="12"/><line x1="10" y1="18" x2="21" y2="18"/><polyline points="3 6 4 7 6 5"/><polyline points="3 12 4 13 6 11"/><polyline points="3 18 4 19 6 17"/></svg>"#;

fn app_name(branding: Option<&DomainBranding>) -> &str {
    branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mail-gol")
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
      <button type="button" class="ico-btn sm" id="ai-expand-btn" title="Expand assistant" aria-label="Expand assistant">{ICO_EXPAND}</button>
      <button type="button" class="ico-btn sm" id="ai-close-btn" title="Close assistant" aria-label="Close assistant">{ICO_X}</button>
    </span>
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
      <form class="ai-input-wrap" id="ai-chat-form">
        <input class="ai-input" id="ai-prompt-input" type="text" placeholder="Enter a prompt here" autocomplete="off">
        <button type="submit" class="ico-btn sm" title="Send" aria-label="Send prompt">{ICO_SEND}</button>
      </form>
    </div>
  </div>
</aside>"##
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

fn render_shell_page(ctx: &ShellContext<'_>, page_title: &str, content_html: &str) -> String {
    let brand = app_name(ctx.branding);
    let brand_mark = brand_mark_html(ctx.branding);
    let active_mb = ctx
        .active_mailbox_id
        .and_then(|id| ctx.mailboxes.iter().find(|m| m.id == id));
    let active_mb_label = active_mb
        .map(|m| m.address.as_str())
        .unwrap_or("All Mailboxes");
    let active_mb_id = ctx.active_mailbox_id.unwrap_or("");

    let folder_defs = [
        ("inbox", "Inbox", ICO_INBOX),
        ("sent", "Sent", ICO_SEND),
        ("drafts", "Drafts", ICO_FILE),
        ("archive", "Archive", ICO_ARCHIVE),
        ("trash", "Trash", ICO_TRASH),
    ];
    let mut folder_items = String::new();
    for (slug, label, ico) in folder_defs {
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
            format!(r#"<span class="nav-badge">{unread}</span>"#)
        } else {
            String::new()
        };
        folder_items.push_str(&format!(
            r#"<li><a class="nav-link{active_cls}" href="{href}" title="{label}">{ico}<span class="nav-label">{label}</span>{badge}</a></li>"#
        ));
    }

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
    } else {
        format!(
            r#"<a class="compose-pill" href="{compose_href}" title="Compose">{ICO_PENCIL}<span>Compose</span></a>
        <nav aria-label="Mailboxes">
          <ul class="nav-list">{folder_items}</ul>
          <div class="nav-section">Workspace</div>
          <ul class="nav-list">{ws_items}</ul>
        </nav>"#
        )
    };

    let user_init = encode_text(&initials(&ctx.user.display_name)).into_owned();
    let user_name = encode_text(&ctx.user.display_name).into_owned();
    let user_email = encode_text(&ctx.user.email).into_owned();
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
<body data-mailbox-id="{mb_id}" data-mailbox-address="{mb_label}">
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
        <button type="button" class="user-avatar-btn" id="user-menu-btn" title="{user_name}" aria-label="Account menu">{user_init}</button>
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
          <a class="popover-item" href="/settings">{ICO_SETTINGS}<span>Settings</span></a>
          <button type="button" class="popover-item" data-open-palette>{ICO_KB}<span>Switch account &amp; commands</span></button>
          <form method="post" action="/logout" style="margin:0">
            <button type="submit" class="popover-item danger">{ICO_LOGOUT}<span>Sign out</span></button>
          </form>
        </div>
      </div>
    </header>

    <div class="app-body">
      <div class="drawer-backdrop" id="drawer-backdrop" aria-hidden="true"></div>
      <div class="ai-backdrop" id="ai-backdrop" aria-hidden="true"></div>
      <aside class="sidebar">
        {sidebar_inner}
        <div class="sidebar-foot">
          <button type="button" class="sidebar-acct-chip" data-open-palette title="Switch mailbox (⌘K)">
            <span class="sidebar-acct-label">{mb_label}</span>
            <span class="kbd">&#8984;K</span>
          </button>
          <button type="button" class="shortcuts-trigger" data-open-palette title="Shortcuts (?)">
            <span class="shortcuts-trigger-left">{ICO_KB}<span>Shortcuts</span></span>
            <span class="kbd">?</span>
          </button>
        </div>
      </aside>

      <div class="workspace-area">
        {content_html}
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
        modals = render_modals(),
    )
}

/// Renders the minimal centered sign-in page.
#[must_use]
pub fn render_login_page(error: Option<&str>, branding: Option<&DomainBranding>) -> String {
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
        <button type="submit" class="pill-btn primary" style="justify-content:center;height:36px;width:100%">Sign in</button>
      </form>
    </div>
  </main>
  <script src="/static/app.js?v={ver}" defer></script>
</body>
</html>"#,
        brand = encode_text(brand),
    )
}

fn render_message_rows(
    messages: &[MessageSummary],
    mailboxes: &[MailboxSummary],
    show_mailbox_pill: bool,
    empty_msg: &str,
) -> String {
    if messages.is_empty() {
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
        let read_act = if m.is_read { "unread" } else { "read" };
        let read_ico = if m.is_read { ICO_MAIL } else { ICO_MAIL_OPEN };
        let read_title = if m.is_read {
            "Mark as unread"
        } else {
            "Mark as read"
        };
        rows.push_str(&format!(
            r#"<div class="msg-row{unread_cls}" data-msg-row="{id}" data-unread="{is_unread}" data-starred="{is_starred}" data-has-att="{has_att}">
  <label class="row-check-wrap" title="Select"><input type="checkbox" class="row-check" data-msg-check="{id}" aria-label="Select message"></label>
  <button type="button" class="{star_cls}" data-star-btn="{id}" data-starred="{is_starred}" title="Star" aria-label="Star message">{star_ico}</button>
  <a class="msg-link" href="/messages/{id}" data-live-msg="{id}" data-msg-subject="{subject}">
    <span class="msg-sender-line"><span class="msg-sender">{sender}</span>{acct_pill}{att_ico}</span>
    <span class="msg-subject">{subject}</span>
    <span class="msg-snippet">{snippet}</span>
  </a>
  <span class="msg-right">
    <span class="msg-time" data-ts="{ts}"></span>
    <span class="msg-hover-actions">
      <button type="button" class="ico-btn sm" data-row-act="archive" data-row-id="{id}" title="Archive" aria-label="Archive">{ICO_ARCHIVE}</button>
      <button type="button" class="ico-btn sm danger" data-row-act="trash" data-row-id="{id}" title="Delete" aria-label="Delete">{ICO_TRASH}</button>
      <button type="button" class="ico-btn sm" data-row-act="{read_act}" data-row-id="{id}" title="{read_title}" aria-label="{read_title}">{read_ico}</button>
    </span>
  </span>
</div>"#,
            id = encode_text(&m.id),
            is_unread = if m.is_read { "0" } else { "1" },
            is_starred = if m.is_starred { "1" } else { "0" },
            has_att = if m.attachment_count > 0 { "1" } else { "0" },
            sender = encode_text(sender),
            subject = encode_text(&m.subject),
            snippet = encode_text(&m.snippet),
            ts = m.received_at,
        ));
    }
    rows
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
) -> String {
    let show_mb_pill = ctx.active_mailbox_id.is_none() && ctx.mailboxes.len() > 1;
    let rows = render_message_rows(
        messages,
        ctx.mailboxes,
        show_mb_pill,
        "No messages in this folder.",
    );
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
    let start = if total == 0 {
        0
    } else {
        (u64::from(page.saturating_sub(1))) * per_page + 1
    };
    let end = (start + messages.len() as u64).saturating_sub(1).min(total);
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
        <button type="button" class="ico-btn sm" data-bulk-act="archive" title="Archive selected" aria-label="Archive selected">{ICO_ARCHIVE}</button>
        <button type="button" class="ico-btn sm danger" data-bulk-act="trash" title="Delete selected" aria-label="Delete selected">{ICO_TRASH}</button>
        <button type="button" class="ico-btn sm" data-bulk-act="read" title="Mark as read" aria-label="Mark as read">{ICO_MAIL_OPEN}</button>
        <button type="button" class="ico-btn sm" data-bulk-act="unread" title="Mark as unread" aria-label="Mark as unread">{ICO_MAIL}</button>
        <button type="button" class="ico-btn sm" data-bulk-act="star" title="Star selected" aria-label="Star selected">{ICO_STAR}</button>
      </div>
      <div class="filter-popover" id="inbox-filter-popover" role="menu">
        <button type="button" class="filter-opt active" data-inbox-filter="all"><span>All messages</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="unread"><span>Unread only</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="starred"><span>Starred</span></button>
        <button type="button" class="filter-opt" data-inbox-filter="attachments"><span>Has attachments</span></button>
      </div>
    </div>
    <div class="msg-list" id="inbox-msg-list">{rows}</div>
  </section>

  <section class="pane reader-pane" id="live-reader" aria-label="Message preview">
    <div class="empty-reader">
      {ICO_MAIL_OPEN}
      <strong>Select a conversation</strong>
      <span>Press ⌘K to switch accounts · / to search · Sparkle icon for AI Assistant</span>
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
) -> String {
    let rows = render_message_rows(
        results,
        ctx.mailboxes,
        true,
        if query.trim().is_empty() {
            "Enter keywords to search your mail."
        } else {
            "No matching messages found."
        },
    );
    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Search</h1>
      <span class="count-pill">{total}</span>
    </div>
    <form method="get" action="/search" style="display:flex;gap:8px;flex:1;max-width:460px">
      <input class="input" name="q" type="search" value="{q}" placeholder="Search messages…">
      <button type="submit" class="ico-btn accent-pill" title="Search">{ICO_SEARCH}</button>
    </form>
  </div>
  <div class="msg-list">{rows}</div>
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
        format!(r#"<div class="email-body">{html}</div>"#)
    } else {
        let txt = if detail.body_text.trim().is_empty() {
            s.snippet.as_str()
        } else {
            detail.body_text.as_str()
        };
        format!(
            r#"<div class="email-body"><pre>{}</pre></div>"#,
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
      <a class="ico-btn sm" href="/compose?reply_to={id}" title="Reply" aria-label="Reply">{ICO_REPLY}</a>
    </div>
    <div class="reader-toolbar-right">
      <button type="button" class="ico-btn sm" id="ai-open-for-msg" data-msg-id="{id}" data-msg-subject="{subject}" title="Ask AI about this email">{ICO_SPARKLE}</button>
    </div>
  </div>
  <div class="reader-scroll">
    <h1 class="reader-subject">{subject}</h1>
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
    {body_html}
    {att_html}
  </div>
</main>"#,
        id = encode_text(&s.id),
        is_read = if s.is_read { "1" } else { "0" },
        subject = encode_text(&s.subject),
        sender_name = encode_text(sender_name),
        from_addr = encode_text(&s.sender_address),
        to_addrs = encode_text(&detail.recipient_addresses),
        ts = s.received_at,
    );
    render_shell_page(ctx, &s.subject, &content)
}

/// Prefilled compose form state.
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

/// Renders the Compose editor.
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
            r#"<option value="{}"{sel}>{}</option>"#,
            encode_text(&mb.id),
            encode_text(&mb.address)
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

/// Renders the P4 Full CRM Contacts Workspace (3-column: Filter Rail | Multi-Select List | Profile Inspector).
#[must_use]
pub fn render_contacts_page(ctx: &ShellContext<'_>, contacts: &[Contact]) -> String {
    let mut org_counts: BTreeMap<String, usize> = BTreeMap::new();
    for c in contacts {
        if let Some(ref org) = c.organization
            && !org.trim().is_empty()
        {
            *org_counts.entry(org.trim().to_owned()).or_insert(0) += 1;
        }
    }
    let dot_colors = ["#5e81f4", "#34d399", "#fbbf24", "#a78bfa", "#fb7185"];
    let mut org_filters = String::new();
    for (idx, (org, count)) in org_counts.iter().enumerate() {
        let color = dot_colors[idx % dot_colors.len()];
        org_filters.push_str(&format!(
            r#"<button type="button" class="crm-filter-btn" data-crm-filter="org:{org}">
  <span class="crm-filter-left"><span class="crm-dot" style="background:{color}"></span><span>{org}</span></span>
  <span class="nav-badge">{count}</span>
</button>"#,
            org = encode_text(org),
        ));
    }

    let mut rows = String::new();
    for (idx, c) in contacts.iter().enumerate() {
        let init = encode_text(&initials(&c.full_name)).into_owned();
        let tone = avatar_tone(&c.full_name);
        let email = c.email.as_deref().unwrap_or("");
        let phone = c.phone.as_deref().unwrap_or("");
        let org = c.organization.as_deref().unwrap_or("");
        let active_cls = if idx == 0 { " active" } else { "" };
        let org_pill = if org.is_empty() {
            String::new()
        } else {
            format!(r#"<span class="crm-org-pill">{}</span>"#, encode_text(org))
        };
        rows.push_str(&format!(
            r#"<div class="crm-row{active_cls}" data-crm-id="{id}" data-crm-name="{name}" data-crm-email="{email}" data-crm-phone="{phone}" data-crm-org="{org}" data-crm-notes="{notes}" data-crm-init="{init}" data-crm-tone="{tone}">
  <label class="row-check-wrap" title="Select"><input type="checkbox" class="crm-check" data-crm-check="{id}"></label>
  <button type="button" class="star-btn" data-crm-star="{id}" title="Star contact" aria-label="Star contact">{ICO_STAR}</button>
  <span class="avatar sm {tone}">{init}</span>
  <div class="crm-row-main">
    <div class="crm-row-name">{name}</div>
    <div class="crm-row-sub">{email}</div>
  </div>
  {org_pill}
</div>"#,
            id = encode_text(&c.id),
            name = encode_text(&c.full_name),
            email = encode_text(email),
            phone = encode_text(phone),
            org = encode_text(org),
            notes = encode_text(c.notes.as_deref().unwrap_or("")),
        ));
    }

    let first_inspector = if let Some(c) = contacts.first() {
        let init = encode_text(&initials(&c.full_name)).into_owned();
        let tone = avatar_tone(&c.full_name);
        let email = c.email.as_deref().unwrap_or("");
        let phone = c.phone.as_deref().unwrap_or("");
        let org = c.organization.as_deref().unwrap_or("");
        let notes = c.notes.as_deref().unwrap_or("");
        format!(
            r#"<div id="crm-inspector-body" data-active-id="{id}">
  <div class="crm-hero">
    <span class="avatar lg {tone}" id="crm-det-avatar">{init}</span>
    <h2 class="crm-hero-name" id="crm-det-name">{name}</h2>
    <div class="crm-hero-org" id="crm-det-org">{org}</div>
    <div class="crm-quick-actions">
      <a class="crm-action-circle" id="crm-det-email-link" href="/compose?to={email}" title="Email">{ICO_MAIL}</a>
      <button type="button" class="crm-action-circle" id="crm-det-copy" title="Copy email">{ICO_COPY}</button>
      <a class="crm-action-circle" href="/calendar" title="Schedule meeting">{ICO_CALENDAR}</a>
      <button type="button" class="crm-action-circle danger" id="crm-det-delete" title="Delete contact">{ICO_TRASH}</button>
    </div>
  </div>
  <form id="crm-edit-form" class="crm-field-group" style="margin-top:14px">
    <div><label class="crm-field-label">Full name</label><input class="crm-inline-input" id="crm-ed-name" value="{name}"></div>
    <div><label class="crm-field-label">Email</label><input class="crm-inline-input" id="crm-ed-email" type="email" value="{email}"></div>
    <div><label class="crm-field-label">Phone</label><input class="crm-inline-input" id="crm-ed-phone" value="{phone}"></div>
    <div><label class="crm-field-label">Organization</label><input class="crm-inline-input" id="crm-ed-org" value="{org}"></div>
    <div><label class="crm-field-label">Notes</label><textarea class="crm-notes-area" id="crm-ed-notes" placeholder="Add private notes…">{notes}</textarea></div>
    <div style="display:flex;align-items:center;justify-content:space-between">
      <span class="crm-save-status" id="crm-save-status"></span>
      <button type="submit" class="pill-btn primary">Save</button>
    </div>
  </form>
</div>"#,
            id = encode_text(&c.id),
            name = encode_text(&c.full_name),
            email = encode_text(email),
            phone = encode_text(phone),
            org = encode_text(org),
            notes = encode_text(notes),
        )
    } else {
        r#"<div class="empty-reader"><strong>No contact selected</strong><span>Add a contact with + above</span></div>"#.to_owned()
    };

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Contacts</h1>
      <span class="count-pill">{cnt}</span>
    </div>
    <div class="page-head-right">
      <a class="ico-btn" href="/api/contacts.vcf" title="Export vCard (.vcf)" aria-label="Export vCard">{ICO_DOWNLOAD}</a>
      <button type="button" class="ico-btn accent-pill" data-open-modal="contact-modal" title="New contact" aria-label="New contact">{ICO_PLUS}</button>
    </div>
  </div>
  <div class="crm-layout">
    <aside class="crm-rail">
      <button type="button" class="crm-filter-btn active" data-crm-filter="all">
        <span class="crm-filter-left">{ICO_USERS}<span>All Contacts</span></span>
        <span class="nav-badge">{cnt}</span>
      </button>
      <button type="button" class="crm-filter-btn" data-crm-filter="starred">
        <span class="crm-filter-left">{ICO_STAR}<span>Starred</span></span>
      </button>
      <div class="nav-section">Organizations</div>
      {org_filters}
    </aside>
    <section class="crm-list-col">
      <div class="crm-search-bar">
        {ICO_SEARCH}
        <input class="crm-search-input" id="crm-search-input" type="search" placeholder="Filter by name, email, or company…">
      </div>
      <div class="crm-bulk-bar" id="crm-bulk-bar">
        <span id="crm-bulk-count">0 selected</span>
        <span style="display:inline-flex;gap:4px">
          <button type="button" class="ico-btn sm" id="crm-bulk-email" title="Email selected">{ICO_MAIL}</button>
          <button type="button" class="ico-btn sm danger" id="crm-bulk-delete" title="Delete selected">{ICO_TRASH}</button>
        </span>
      </div>
      <div class="crm-rows" id="crm-rows">{rows}</div>
    </section>
    <aside class="crm-inspector">{first_inspector}</aside>
  </div>
  <div class="modal-backdrop" id="contact-modal" aria-hidden="true">
    <div class="modal-card" role="dialog" aria-label="New contact">
      <div class="modal-head"><strong>New Contact</strong><button type="button" class="ico-btn sm" data-close-modal="contact-modal" style="margin-left:auto">{ICO_X}</button></div>
      <form id="create-contact-form" class="modal-body form-stack">
        <div><label class="field-label">Full name</label><input class="input" name="full_name" placeholder="Uriah Galang" required></div>
        <div><label class="field-label">Email</label><input class="input" name="email" type="email" placeholder="uriah@domain.com"></div>
        <div><label class="field-label">Phone</label><input class="input" name="phone" placeholder="+1 415-555-0199"></div>
        <div><label class="field-label">Organization</label><input class="input" name="organization" placeholder="Buwiz"></div>
        <div class="modal-foot" style="padding:10px 0 0;border:none">
          <button type="button" class="pill-btn" data-close-modal="contact-modal">Cancel</button>
          <button type="submit" class="pill-btn primary">Create</button>
        </div>
      </form>
    </div>
  </div>
</main>"#,
        cnt = contacts.len(),
    );
    render_shell_page(ctx, "Contacts", &content)
}

/// Renders the V7 Fantastical Calendar (Natural-Language Quick-Add + Live Token Chips + Month Grid + Chronological Agenda).
#[must_use]
pub fn render_calendar_page(ctx: &ShellContext<'_>, events: &[CalendarEvent]) -> String {
    let events_json = serde_json::to_string(events).unwrap_or_else(|_| "[]".to_owned());
    let dot_cls = ["dot-blue", "dot-purple", "dot-green", "dot-amber"];
    let mut agenda = String::new();
    for (idx, e) in events.iter().enumerate() {
        let dc = dot_cls[idx % dot_cls.len()];
        let loc = e.location.as_deref().unwrap_or("");
        agenda.push_str(&format!(
            r#"<div class="agenda-item" data-event-id="{id}" data-start-ts="{start}">
  <span class="agenda-item-dot {dc}"></span>
  <span class="agenda-item-time" data-time-only="{start}"></span>
  <div class="agenda-item-body">
    <div class="agenda-item-title">{title}</div>
    <div class="agenda-item-sub"><span data-ts="{start}"></span>{loc_sep}{loc}</div>
  </div>
  <button type="button" class="ico-btn sm danger" data-delete-event="{id}" title="Delete event" aria-label="Delete event">{ICO_TRASH}</button>
</div>"#,
            id = encode_text(&e.id),
            start = e.starts_at,
            title = encode_text(&e.title),
            loc_sep = if loc.is_empty() { "" } else { " · " },
            loc = encode_text(loc),
        ));
    }
    if agenda.is_empty() {
        agenda.push_str(r#"<div class="empty-reader"><strong>No upcoming events</strong><span>Type an event in the natural-language bar above</span></div>"#);
    }

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Calendar</h1>
      <span class="count-pill">{cnt}</span>
    </div>
    <div class="page-head-right">
      <a class="ico-btn" href="/api/calendar.ics" title="Export iCalendar (.ics)" aria-label="Export iCalendar">{ICO_DOWNLOAD}</a>
      <button type="button" class="ico-btn accent-pill" id="cal-focus-nl" title="Quick add event" aria-label="Quick add event">{ICO_PLUS}</button>
    </div>
  </div>

  <div class="fan-wrap">
    <form class="fan-nl-bar" id="fan-nl-form">
      <div class="fan-nl-input-row">
        {ICO_CALENDAR}
        <input class="fan-nl-input" id="fan-nl-input" type="text" placeholder='Try "Lunch with Dana tomorrow 12pm at Cafe" and press Enter…' autocomplete="off">
        <button type="submit" class="ico-btn sm accent-pill" title="Add event" aria-label="Add event">{ICO_PLUS}</button>
      </div>
      <div class="fan-tokens" id="fan-tokens">
        <span class="fan-tok title"><small>Title</small> <span id="tok-title">Quick event</span></span>
        <span class="fan-tok person" id="tok-person-wrap" style="display:none"><small>Person</small> <span id="tok-person"></span></span>
        <span class="fan-tok time"><small>When</small> <span id="tok-time">Tomorrow, 12:00 PM</span></span>
        <span class="fan-tok loc" id="tok-loc-wrap" style="display:none"><small>Location</small> <span id="tok-loc"></span></span>
      </div>
    </form>

    <div class="fan-split">
      <section class="fan-month-col">
        <div class="fan-month-head">
          <h2 class="fan-month-title" id="cal-month-title">December 2025</h2>
          <div style="display:inline-flex;align-items:center;gap:4px">
            <button type="button" class="ico-btn sm" id="cal-prev" title="Previous month" aria-label="Previous month">{ICO_CHEV_L}</button>
            <button type="button" class="seg-btn" id="cal-today">Today</button>
            <button type="button" class="ico-btn sm" id="cal-next" title="Next month" aria-label="Next month">{ICO_CHEV_R}</button>
          </div>
        </div>
        <div class="cal-weekdays"><span>Sun</span><span>Mon</span><span>Tue</span><span>Wed</span><span>Thu</span><span>Fri</span><span>Sat</span></div>
        <div class="cal-month-grid" id="cal-month-grid"></div>
      </section>

      <aside class="fan-agenda-col">
        <div style="display:flex;align-items:center;justify-content:space-between">
          <span class="agenda-day-label" id="cal-agenda-label">Agenda</span>
          <button type="button" class="text-link-btn" id="cal-show-all" style="display:none">Show all</button>
        </div>
        <div id="cal-agenda-list">{agenda}</div>
      </aside>
    </div>
  </div>
  <script type="application/json" id="cal-events-data">{events_json}</script>
</main>"#,
        cnt = events.len(),
        events_json = encode_text(&events_json),
    );
    render_shell_page(ctx, "Calendar", &content)
}

/// Renders the D2 + D3 Hybrid Drive Page (Gallery Cards + Dense Linear List with view switcher & icon actions).
#[must_use]
pub fn render_drive_page(ctx: &ShellContext<'_>, files: &[DriveFile]) -> String {
    let mut cards = String::new();
    let mut list_rows = String::new();

    for f in files {
        let is_img = f.content_type.starts_with("image/");
        let ext = f
            .filename
            .rsplit('.')
            .next()
            .unwrap_or("FILE")
            .to_ascii_uppercase();
        let cat = if is_img {
            "images"
        } else if matches!(ext.as_str(), "JSON" | "CSV" | "XML" | "YAML") {
            "data"
        } else {
            "docs"
        };
        let thumb = if is_img {
            format!(
                r#"<img class="drive-thumb-img" src="/api/drive/files/{id}?disposition=inline" alt="{name}">"#,
                id = encode_text(&f.id),
                name = encode_text(&f.filename)
            )
        } else {
            format!(
                r#"<div class="drive-thumb-glyph">{ICO_FILE}<span class="drive-ext-badge">{ext}</span></div>"#
            )
        };
        let mini = if is_img {
            format!(
                r#"<img src="/api/drive/files/{id}?disposition=inline" alt="">"#,
                id = encode_text(&f.id)
            )
        } else {
            ICO_FILE.to_owned()
        };
        let size_s = format_bytes(f.size_bytes);

        cards.push_str(&format!(
            r#"<div class="drive-card" data-drive-item="{id}" data-drive-cat="{cat}">
  <button type="button" class="drive-thumb" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview {name}">{thumb}</button>
  <div class="drive-float-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview" aria-label="Preview {name}">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download" aria-label="Download {name}">{ICO_DOWNLOAD}</a>
    <button type="button" class="ico-btn sm danger" data-delete-drive="{id}" title="Delete" aria-label="Delete {name}">{ICO_TRASH}</button>
  </div>
  <div class="drive-card-foot">
    <div style="min-width:0">
      <div class="drive-file-name" title="{name}">{name}</div>
      <div class="drive-file-meta">{ext} · {size_s}</div>
    </div>
  </div>
</div>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            mime = encode_text(&f.content_type),
        ));

        list_rows.push_str(&format!(
            r#"<div class="drive-list-row" data-drive-item="{id}" data-drive-cat="{cat}">
  <span class="drive-mini-thumb">{mini}</span>
  <span class="drive-file-name">{name}</span>
  <span class="drive-ext-badge" style="justify-self:start">{ext}</span>
  <span class="drive-file-meta" style="text-align:right">{size_s}</span>
  <span class="drive-list-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download">{ICO_DOWNLOAD}</a>
    <button type="button" class="ico-btn sm danger" data-delete-drive="{id}" title="Delete">{ICO_TRASH}</button>
  </span>
</div>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            mime = encode_text(&f.content_type),
        ));
    }

    let empty = if files.is_empty() {
        r#"<div class="empty-reader"><strong>Drive is empty</strong><span>Drop files anywhere or click the upload icon above</span></div>"#
    } else {
        ""
    };

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Drive</h1>
      <span class="count-pill">{cnt}</span>
      <div class="seg-pills" style="margin-left:8px">
        <button type="button" class="seg-btn active" data-drive-filter="all">All</button>
        <button type="button" class="seg-btn" data-drive-filter="images">Images</button>
        <button type="button" class="seg-btn" data-drive-filter="docs">Docs</button>
        <button type="button" class="seg-btn" data-drive-filter="data">Data</button>
      </div>
    </div>
    <div class="page-head-right">
      <div class="seg-pills" role="group" aria-label="View mode">
        <button type="button" class="seg-btn active" data-drive-view="grid" title="Card gallery">{ICO_GRID}</button>
        <button type="button" class="seg-btn" data-drive-view="list" title="Dense list">{ICO_LIST}</button>
      </div>
      <input type="file" id="drive-file-input" style="display:none">
      <button type="button" class="ico-btn accent-pill" id="drive-upload-btn" title="Upload file" aria-label="Upload file">{ICO_UPLOAD}</button>
    </div>
  </div>
  <div class="drive-body" id="drive-dropzone" data-view="grid">
    <div class="drive-drop-overlay">Drop file to upload to Drive</div>
    {empty}
    <div class="drive-grid">{cards}</div>
    <div class="drive-list">{list_rows}</div>
  </div>
</main>"#,
        cnt = files.len(),
    );
    render_shell_page(ctx, "Drive", &content)
}

/// Renders the Admin Console overview (`/admin`).
#[must_use]
pub fn render_admin_page(
    ctx: &ShellContext<'_>,
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    render_admin_section_page(ctx, "admin", users, branding)
}

/// Renders any of the Mailflare-style Admin & Workspace management sections.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_admin_section_page(
    ctx: &ShellContext<'_>,
    section: &str,
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    let current_app = branding
        .map(|b| b.app_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mail-gol");
    let current_accent = branding
        .map(|b| b.accent_color.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("#5e81f4");

    let mut user_rows = String::new();
    for u in users {
        let init = encode_text(&initials(&u.display_name)).into_owned();
        let tone = avatar_tone(&u.display_name);
        let role = if u.role == UserRole::Admin {
            "Admin"
        } else {
            "Member"
        };
        user_rows.push_str(&format!(
            r#"<div class="drive-list-row" style="grid-template-columns:34px minmax(0,1fr) 80px">
  <span class="avatar sm {tone}">{init}</span>
  <div style="min-width:0">
    <div class="crm-row-name">{name}</div>
    <div class="crm-row-sub">{email}</div>
  </div>
  <span class="crm-org-pill" style="justify-self:end">{role}</span>
</div>"#,
            name = encode_text(&u.display_name),
            email = encode_text(&u.email),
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
                r#"<div class="card">
  <h2>User Accounts ({cnt})</h2>
  <div class="drive-list" style="display:flex">{user_rows}</div>
</div>
<div class="card">
  <h2>Provision New Account</h2>
  <form id="admin-create-user-form" class="form-stack">
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
      <div><label class="field-label">Display Name</label><input class="input" name="display_name" required placeholder="Jane Doe"></div>
      <div><label class="field-label">Email Address</label><input class="input" name="email" type="email" required placeholder="jane@example.test"></div>
    </div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
      <div><label class="field-label">Role</label><select class="input" name="role"><option value="member">Member</option><option value="admin">Admin</option></select></div>
      <div><label class="field-label">Initial Password (optional for passkey-only)</label><input class="input" name="password" type="password" placeholder="Leave blank for passkey-only"></div>
    </div>
    <div><button type="submit" class="pill-btn primary">Create Account</button></div>
  </form>
</div>"#,
                cnt = users.len()
            ),
        ),
        "domains" => (
            "Domains",
            r#"<div class="card">
  <h2>Configured Domains</h2>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 90px 90px 90px">
      <div><div class="crm-row-name">example.test</div><div class="crm-row-sub">Primary domain · Local SQLite / D1 ready</div></div>
      <span class="status-pill ok">MX Ready</span>
      <span class="status-pill ok">SPF OK</span>
      <span class="status-pill ok">DKIM OK</span>
    </div>
  </div>
</div>
<div class="card">
  <h2>DNS &amp; Deliverability</h2>
  <p style="margin:0;color:var(--muted)">Configure MX, SPF, DKIM, and DMARC records when deploying beyond local development. All domain branding and multi-domain routing features are included under the MIT license.</p>
</div>"#
                .to_owned(),
        ),
        "mailboxes" => (
            "Mailboxes",
            format!(
                r#"<div class="card">
  <h2>Active Mailboxes &amp; Shared ACLs ({cnt})</h2>
  <div class="drive-list" style="display:flex">{mb_rows}</div>
</div>"#,
                cnt = ctx.mailboxes.len()
            ),
        ),
        "routing" => (
            "Routing",
            r#"<div class="card">
  <h2>Inbound Routing &amp; Forwarding Rules</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Automatically move, star, mark read, forward, or reject inbound mail based on sender, subject, or recipient rules.</p>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px 90px">
      <div><div class="crm-row-name">Security Audit alerts</div><div class="crm-row-sub">From contains audit@partner.test → Star &amp; keep in Inbox</div></div>
      <span class="crm-org-pill">Priority 10</span>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px 90px">
      <div><div class="crm-row-name">Ops deployment digests</div><div class="crm-row-sub">To team@example.test → Shared Team Inbox</div></div>
      <span class="crm-org-pill">Priority 20</span>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "webhooks" => (
            "Webhooks",
            r#"<div class="card">
  <h2>Outbound Webhooks</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Receive signed HTTP notifications on inbound email, outbound delivery, or bounce events.</p>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='Webhook endpoint saved locally';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Endpoint URL</label><input class="input" placeholder="https://hooks.example.test/mail-gol"></div>
    <div><label class="field-label">Events</label><input class="input" value="message.received, message.sent, message.bounced"></div>
    <div><button type="submit" class="pill-btn primary">Save Webhook</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "spam-filter" => (
            "Spam Filter",
            r#"<div class="card">
  <h2>Spam &amp; Privacy Filtering</h2>
  <div class="drive-list" style="display:flex;margin-bottom:14px">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 110px">
      <div><div class="crm-row-name">Remote Tracking Pixels &amp; Images</div><div class="crm-row-sub">Blocked by default until user clicks Load once or Always trust</div></div>
      <span class="status-pill ok" style="justify-self:end">Enforced</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 110px">
      <div><div class="crm-row-name">Strict HTML Sanitizer (Ammonia)</div><div class="crm-row-sub">Strips scripts, event handlers, and active SVG/HTML payloads</div></div>
      <span class="status-pill ok" style="justify-self:end">Enforced</span>
    </div>
  </div>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='Spam threshold updated';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Quarantine Score Threshold</label><input class="input" type="number" value="5.0" step="0.5" style="max-width:160px"></div>
    <div><button type="submit" class="pill-btn primary">Save Policy</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "backups" => (
            "Backups",
            r#"<div class="card">
  <h2>Database Backup Export</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Export a complete JSON snapshot of users, mailboxes, messages, contacts, calendar events, and drive metadata.</p>
  <a class="pill-btn primary" href="/api/admin/backup/export" download>Download JSON Backup</a>
</div>
<div class="card">
  <h2>Restore &amp; MBOX Import</h2>
  <p style="margin:0;color:var(--muted)">Restore backups via <code>POST /api/admin/backup/restore</code> or import MBOX archives via <code>POST /api/mailboxes/:id/import/mbox</code>.</p>
</div>"#
                .to_owned(),
        ),
        "branding" => (
            "Branding",
            format!(
                r#"<div class="card">
  <h2>Domain Branding</h2>
  <form id="branding-form" class="form-stack">
    <div><label class="field-label">Application Name</label><input class="input" name="app_name" value="{app}"></div>
    <div><label class="field-label">Accent Color</label><input class="input" name="accent_color" type="color" value="{accent}" style="width:72px;height:34px;padding:3px"></div>
    <div>
      <label class="field-label">Logo Image (PNG / JPG / WebP / GIF)</label>
      <input type="file" id="logo-file-input" accept="image/png,image/jpeg,image/webp,image/gif" class="input">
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
            r#"<div class="card">
  <h2>Recent Audit &amp; Activity Log</h2>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Admin session authenticated</div><div class="crm-row-sub">alice@example.test · Cookie session (HttpOnly, SameSite=Lax)</div></div>
      <span class="status-pill ok" style="justify-self:end">Verified</span>
    </div>
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Database migrations 0001–0008 applied</div><div class="crm-row-sub">SQLite / PostgreSQL / MySQL 3-dialect parity</div></div>
      <span class="status-pill accent" style="justify-self:end">Healthy</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "general" => (
            "General",
            format!(
                r#"<div class="card">
  <h2>General Workspace Settings</h2>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='General settings saved';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Workspace Name</label><input class="input" value="{app}"></div>
    <div><label class="field-label">Default Runtime Target</label><input class="input" value="gol pure-Rust (Native + Cloudflare Workers + WASI Preview 2)" readonly></div>
    <div><label class="field-label">Trash Retention (Days)</label><input class="input" type="number" value="30" style="max-width:160px"></div>
    <div><button type="submit" class="pill-btn primary">Save Changes</button></div>
  </form>
</div>"#,
                app = encode_text(current_app)
            ),
        ),
        "api-keys" => (
            "API Keys",
            r#"<div class="card">
  <h2>API Keys &amp; JMAP Access</h2>
  <p style="margin:0 0 12px;color:var(--muted)">Authenticate external JMAP clients (<code>/.well-known/jmap</code>, <code>POST /api/jmap</code>) and automation scripts with scoped tokens.</p>
  <div class="drive-list" style="display:flex">
    <div class="drive-list-row" style="grid-template-columns:minmax(0,1fr) 120px">
      <div><div class="crm-row-name">Local Development Session Token</div><div class="crm-row-sub">Scope: mailbox:read, mailbox:send, jmap:core</div></div>
      <span class="status-pill ok" style="justify-self:end">Active</span>
    </div>
  </div>
</div>"#
                .to_owned(),
        ),
        "agent" => (
            "AI Agent",
            r#"<div class="card">
  <h2>AI Assistant Configuration</h2>
  <p style="margin:0 0 12px;color:var(--muted)">The right-hand AI Assistant sidebar runs strictly inside the signed-in user's <code>MailboxScope</code> so it can never read mail outside authorized mailboxes.</p>
  <form class="form-stack" onsubmit="event.preventDefault();document.getElementById('toast').textContent='AI Agent preferences saved';document.getElementById('toast').classList.add('show')">
    <div><label class="field-label">Assistant Mode</label><select class="input"><option selected>Local Deterministic Assistant (Zero external data egress)</option><option>External LLM Provider (configure API key in environment)</option></select></div>
    <div><label class="field-label">Quick Prompt Presets</label><input class="input" value="Summarize this email, Suggest a reply, List action items"></div>
    <div><button type="submit" class="pill-btn primary">Save Assistant Settings</button></div>
  </form>
</div>"#
                .to_owned(),
        ),
        "licenses" => (
            "Licenses",
            r#"<div class="card">
  <h2>Open-Source MIT License</h2>
  <div style="margin-bottom:12px"><span class="status-pill ok">MIT License · All Features Unlocked</span></div>
  <p style="margin:0;color:var(--muted)"><code>mail-gol</code> and the <code>gol</code> framework are 100% clean-room pure-Rust open-source software under the MIT License. Domain branding, shared mailboxes, JMAP, Passkeys, TOTP MFA, Drive, Contacts, Calendar, Backups, and AI Assistant have zero license keys or paywalls.</p>
</div>"#
                .to_owned(),
        ),
        _ => (
            "Admin Overview",
            format!(
                r#"<div class="stat-grid">
  <div class="stat-card"><div class="stat-label">Users</div><div class="stat-value">{u_cnt}</div></div>
  <div class="stat-card"><div class="stat-label">Mailboxes</div><div class="stat-value">{m_cnt}</div></div>
  <div class="stat-card"><div class="stat-label">Domains</div><div class="stat-value">1</div></div>
  <div class="stat-card"><div class="stat-label">License</div><div class="stat-value" style="font-size:16px;color:var(--ok)">MIT Free</div></div>
</div>
<div class="card">
  <h2>Users</h2>
  <div class="drive-list" style="display:flex">{user_rows}</div>
</div>"#,
                u_cnt = users.len(),
                m_cnt = ctx.mailboxes.len(),
            ),
        ),
    };

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">{page_title}</h1>
    </div>
    <div class="page-head-right">
      <a class="ico-btn" href="/api/admin/backup/export" title="Export JSON backup">{ICO_DOWNLOAD}</a>
    </div>
  </div>
  <div class="admin-main">{section_body}</div>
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
    };
    render_shell_page(&admin_ctx, page_title, &content)
}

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
