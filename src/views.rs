//! Server-rendered HTML views for the `mail-gol` webmail shell.

use html_escape::encode_text;

use crate::access::UserRole;
use crate::admin::DomainBranding;
use crate::drive::DriveFile;
use crate::pim::{CalendarEvent, Contact};
use crate::repo::{FolderSummary, MessageDetail, MessageSummary, User};

const BASE_CSS: &str = r"
:root {
  --bg: #f7f6f2;
  --surface: #ffffff;
  --ink: #18181b;
  --muted: #52525b;
  --border: #e4e4e7;
  --accent: #0f766e;
  --accent-soft: #f0fdfa;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif;
  background: var(--bg);
  color: var(--ink);
  line-height: 1.5;
}
a { color: var(--accent); text-decoration: none; }
a:hover { text-decoration: underline; }
.shell { display: grid; grid-template-columns: 248px 1fr; min-height: 100vh; }
.sidebar {
  background: var(--surface);
  border-right: 1px solid var(--border);
  padding: 20px 16px;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.brand { font-weight: 700; font-size: 1.15rem; letter-spacing: -0.02em; }
.nav-section { font-size: 0.72rem; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); margin: 8px 0 4px 10px; }
.folder-list { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 3px; }
.folder-link {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: 7px 10px;
  border-radius: 6px;
  color: var(--ink);
  font-size: 0.92rem;
}
.folder-link.active, .folder-link:hover { background: var(--accent-soft); text-decoration: none; }
.badge {
  background: var(--accent);
  color: #fff;
  font-size: 0.72rem;
  padding: 1px 7px;
  border-radius: 999px;
}
.main { padding: 24px 32px; max-width: 980px; }
.topbar { display: flex; justify-content: space-between; align-items: center; gap: 16px; margin-bottom: 16px; flex-wrap: wrap; }
.search-form { display: flex; gap: 8px; flex: 1; max-width: 420px; }
.search-form input { margin: 0; flex: 1; }
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  overflow: hidden;
  margin-bottom: 16px;
}
.msg-row {
  display: grid;
  grid-template-columns: 180px 1fr 90px;
  gap: 12px;
  padding: 13px 16px;
  border-bottom: 1px solid var(--border);
  color: var(--ink);
}
.msg-row:last-child { border-bottom: none; }
.msg-row.unread { font-weight: 600; background: #fcfcfb; }
.muted { color: var(--muted); font-size: 0.875rem; }
.login-wrap { max-width: 400px; margin: 10vh auto; padding: 28px; }
input[type=email], input[type=password], input[type=text], input[type=search], textarea {
  width: 100%; padding: 9px 12px; margin: 5px 0 12px;
  border: 1px solid var(--border); border-radius: 6px; font-size: 0.94rem; font-family: inherit;
}
button, .btn {
  display: inline-block;
  background: var(--accent); color: #fff; border: none; border-radius: 6px;
  padding: 9px 15px; font-weight: 600; cursor: pointer; font-size: 0.9rem;
}
.btn-secondary { background: #27272a; color: #fff; }
.att-list { list-style: none; padding: 0; display: flex; gap: 10px; flex-wrap: wrap; }
.att-pill {
  border: 1px solid var(--border); border-radius: 6px; padding: 6px 10px; background: var(--bg);
}
table { width: 100%; border-collapse: collapse; }
th, td { text-align: left; padding: 11px 14px; border-bottom: 1px solid var(--border); font-size: 0.92rem; }
th { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); background: #fafaf9; }
tr:last-child td { border-bottom: none; }
";

/// Renders the sign-in page.
#[must_use]
pub fn render_login_page(error: Option<&str>) -> String {
    let err_html = match error {
        Some(msg) => format!(
            r#"<p style="color:#b91c1c;margin:0 0 12px">{}</p>"#,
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
  <title>Sign in — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <main class="card login-wrap">
    <div class="brand" style="margin-bottom:6px">mail-gol</div>
    <p class="muted" style="margin-top:0">Pure-Rust WebAssembly Webmail (MIT)</p>
    {err_html}
    <form method="post" action="/login">
      <label for="email">Email</label>
      <input id="email" name="email" type="email" required autocomplete="username" value="alice@example.test">
      <label for="password">Password</label>
      <input id="password" name="password" type="password" required autocomplete="current-password" value="demo-password-123">
      <button type="submit" style="width:100%">Sign in</button>
    </form>
    <p class="muted" style="margin:14px 0 0;font-size:0.8rem">Demo accounts: <code>alice@example.test</code> (admin) or <code>bob@example.test</code> / <code>demo-password-123</code></p>
  </main>
</body>
</html>"#
    )
}

fn render_sidebar(user: &User, folders: &[FolderSummary], active_nav: &str) -> String {
    let mut items = String::new();
    for f in folders {
        let active_cls = if f.slug == active_nav { " active" } else { "" };
        let badge = if f.unread_count > 0 {
            format!(r#"<span class="badge">{}</span>"#, f.unread_count)
        } else {
            String::new()
        };
        items.push_str(&format!(
            r#"<li><a class="folder-link{active_cls}" href="/inbox?folder={slug}&amp;mailbox_id={mb}"><span>{name} <small class="muted">({addr})</small></span>{badge}</a></li>"#,
            slug = encode_text(&f.slug),
            mb = encode_text(&f.mailbox_id),
            name = encode_text(&f.name),
            addr = encode_text(&f.mailbox_address),
        ));
    }

    let app_link = |slug: &str, href: &str, label: &str| {
        let cls = if active_nav == slug { " active" } else { "" };
        format!(r#"<li><a class="folder-link{cls}" href="{href}">{label}</a></li>"#)
    };
    let mut apps = String::new();
    apps.push_str(&app_link("search", "/search", "Search"));
    apps.push_str(&app_link("contacts", "/contacts", "Contacts"));
    apps.push_str(&app_link("calendar", "/calendar", "Calendar"));
    apps.push_str(&app_link("drive", "/drive", "Drive"));
    if user.role == UserRole::Admin {
        apps.push_str(&app_link("admin", "/admin", "Admin"));
    }

    format!(
        r#"<aside class="sidebar">
  <div>
    <div class="brand">mail-gol</div>
    <div class="muted">{email}</div>
    <p style="margin:12px 0 0"><a href="/compose" class="btn" style="display:block;text-align:center">Compose</a></p>
  </div>
  <nav>
    <div class="nav-section">Mailboxes</div>
    <ul class="folder-list">{items}</ul>
    <div class="nav-section" style="margin-top:14px">Workspace</div>
    <ul class="folder-list">{apps}</ul>
  </nav>
  <form method="post" action="/logout" style="margin-top:auto">
    <button type="submit" class="btn-secondary" style="width:100%">Sign out</button>
  </form>
</aside>"#,
        email = encode_text(&user.email),
    )
}

fn render_message_rows(messages: &[MessageSummary], empty_text: &str) -> String {
    let mut rows = String::new();
    if messages.is_empty() {
        rows.push_str(&format!(
            r#"<div style="padding:24px" class="muted">{}</div>"#,
            encode_text(empty_text)
        ));
    } else {
        for m in messages {
            let unread_cls = if m.is_read { "" } else { " unread" };
            let att_label = if m.attachment_count > 0 {
                format!(" ({} att)", m.attachment_count)
            } else {
                String::new()
            };
            rows.push_str(&format!(
                r#"<a class="msg-row{unread_cls}" href="/messages/{id}">
  <span>{sender}</span>
  <span>{subject} <span class="muted">— {snippet}{att_label}</span></span>
  <span class="muted" style="text-align:right">{folder}</span>
</a>"#,
                id = encode_text(&m.id),
                sender = encode_text(&m.sender_name),
                subject = encode_text(&m.subject),
                snippet = encode_text(&m.snippet),
                folder = encode_text(&m.folder_slug),
            ));
        }
    }
    rows
}

/// Renders the folder + paginated message list shell.
#[must_use]
pub fn render_inbox_page(
    user: &User,
    folders: &[FolderSummary],
    active_folder: &str,
    messages: &[MessageSummary],
) -> String {
    let sidebar = render_sidebar(user, folders, active_folder);
    let rows = render_message_rows(messages, "No messages in this folder.");

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{folder} — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <div class="topbar">
        <h1 style="margin:0;text-transform:capitalize">{folder}</h1>
        <form class="search-form" method="get" action="/search">
          <input type="search" name="q" placeholder="Search mail (FTS5)...">
          <button type="submit">Search</button>
        </form>
      </div>
      <div class="card">{rows}</div>
    </main>
  </div>
</body>
</html>"#,
        folder = encode_text(active_folder),
    )
}

/// Renders the FTS5 search page.
#[must_use]
pub fn render_search_page(
    user: &User,
    folders: &[FolderSummary],
    query: &str,
    results: &[MessageSummary],
) -> String {
    let sidebar = render_sidebar(user, folders, "search");
    let empty_msg = if query.trim().is_empty() {
        "Enter keywords to search across your authorized mailboxes."
    } else {
        "No matching messages found."
    };
    let rows = render_message_rows(results, empty_msg);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Search — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <div class="topbar">
        <h1 style="margin:0">Search</h1>
        <form class="search-form" method="get" action="/search">
          <input type="search" name="q" value="{q}" placeholder="Search mail (FTS5)...">
          <button type="submit">Search</button>
        </form>
      </div>
      <div class="card">{rows}</div>
    </main>
  </div>
</body>
</html>"#,
        q = encode_text(query),
    )
}

/// Renders a single message detail page with sanitized HTML and attachment download links.
#[must_use]
pub fn render_message_page(
    user: &User,
    folders: &[FolderSummary],
    detail: &MessageDetail,
) -> String {
    let sidebar = render_sidebar(user, folders, &detail.summary.folder_slug);
    let body_block = match &detail.body_html_sanitized {
        Some(safe_html) => format!(r#"<div class="email-html">{safe_html}</div>"#),
        None => format!(
            r#"<pre style="white-space:pre-wrap;font-family:inherit">{}</pre>"#,
            encode_text(&detail.body_text)
        ),
    };

    let mut att_html = String::new();
    if !detail.attachments.is_empty() {
        att_html.push_str(r#"<h3 style="margin-top:24px">Attachments</h3><ul class="att-list">"#);
        for a in &detail.attachments {
            att_html.push_str(&format!(
                r#"<li class="att-pill"><a href="/api/attachments/{id}">{name}</a> <span class="muted">({size} B)</span></li>"#,
                id = encode_text(&a.id),
                name = encode_text(&a.filename),
                size = a.size_bytes,
            ));
        }
        att_html.push_str("</ul>");
    }

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{subject} — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <p style="margin-top:0"><a href="/inbox?folder={folder}">&larr; Back to {folder}</a></p>
      <article class="card" style="padding:24px">
        <h1 style="margin-top:0">{subject}</h1>
        <p class="muted">From: {sender_name} &lt;{sender_addr}&gt; &middot; To: {to}</p>
        <hr style="border:none;border-top:1px solid var(--border);margin:16px 0">
        {body_block}
        {att_html}
      </article>
    </main>
  </div>
</body>
</html>"#,
        subject = encode_text(&detail.summary.subject),
        folder = encode_text(&detail.summary.folder_slug),
        sender_name = encode_text(&detail.summary.sender_name),
        sender_addr = encode_text(&detail.summary.sender_address),
        to = encode_text(&detail.recipient_addresses),
    )
}

/// Renders the server-rendered compose form.
#[must_use]
pub fn render_compose_page(
    user: &User,
    folders: &[FolderSummary],
    default_mailbox_id: &str,
    error: Option<&str>,
) -> String {
    let sidebar = render_sidebar(user, folders, "");
    let err_html = match error {
        Some(msg) => format!(
            r#"<p style="color:#b91c1c;margin:0 0 12px">{}</p>"#,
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
  <title>Compose — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <h1 style="margin-top:0">Compose</h1>
      <div class="card" style="padding:24px">
        {err_html}
        <form method="post" action="/compose">
          <input type="hidden" name="mailbox_id" value="{mb}">
          <label for="to">To</label>
          <input id="to" name="to" type="text" required placeholder="bob@example.test">
          <label for="subject">Subject</label>
          <input id="subject" name="subject" type="text" required>
          <label for="body_text">Message</label>
          <textarea id="body_text" name="body_text" rows="10"></textarea>
          <button type="submit">Send</button>
        </form>
      </div>
    </main>
  </div>
</body>
</html>"#,
        mb = encode_text(default_mailbox_id),
    )
}

/// Renders the user-scoped Contacts page with vCard 4.0 export and quick-add form.
#[must_use]
pub fn render_contacts_page(
    user: &User,
    folders: &[FolderSummary],
    contacts: &[Contact],
) -> String {
    let sidebar = render_sidebar(user, folders, "contacts");
    let mut rows = String::new();
    for c in contacts {
        rows.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td>{}</td><td>{}</td></tr>",
            encode_text(&c.full_name),
            encode_text(c.email.as_deref().unwrap_or("—")),
            encode_text(c.organization.as_deref().unwrap_or("—")),
        ));
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<tr><td colspan="3" class="muted">No contacts yet. Add one below.</td></tr>"#,
        );
    }

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Contacts — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <div class="topbar">
        <h1 style="margin:0">Contacts</h1>
        <a class="btn btn-secondary" href="/api/contacts.vcf">Export vCard (.vcf)</a>
      </div>
      <div class="card">
        <table>
          <thead><tr><th>Name</th><th>Email</th><th>Organization</th></tr></thead>
          <tbody>{rows}</tbody>
        </table>
      </div>
      <div class="card" style="padding:20px">
        <h2 style="margin-top:0;font-size:1.05rem">Add Contact</h2>
        <form method="post" action="/contacts">
          <label for="full_name">Full name</label>
          <input id="full_name" name="full_name" type="text" required placeholder="Dana Reyes">
          <label for="email">Email</label>
          <input id="email" name="email" type="email" placeholder="dana@partner.test">
          <label for="organization">Organization</label>
          <input id="organization" name="organization" type="text" placeholder="Partner Co">
          <button type="submit">Save Contact</button>
        </form>
      </div>
    </main>
  </div>
</body>
</html>"#
    )
}

/// Renders the user-scoped Calendar page with RFC 5545 `.ics` export.
#[must_use]
pub fn render_calendar_page(
    user: &User,
    folders: &[FolderSummary],
    events: &[CalendarEvent],
) -> String {
    let sidebar = render_sidebar(user, folders, "calendar");
    let mut rows = String::new();
    for ev in events {
        rows.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td>{}</td><td>{} .. {}</td></tr>",
            encode_text(&ev.title),
            encode_text(ev.location.as_deref().unwrap_or("—")),
            ev.starts_at,
            ev.ends_at,
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan="3" class="muted">No calendar events yet. Create events via <code>POST /api/calendar/events</code>.</td></tr>"#);
    }
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Calendar — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <div class="topbar">
        <h1 style="margin:0">Calendar</h1>
        <a class="btn btn-secondary" href="/api/calendar.ics">Export iCalendar (.ics)</a>
      </div>
      <div class="card">
        <table>
          <thead><tr><th>Title</th><th>Location</th><th>Window (Unix)</th></tr></thead>
          <tbody>{rows}</tbody>
        </table>
      </div>
    </main>
  </div>
</body>
</html>"#
    )
}

/// Renders the user-scoped Drive vault page.
#[must_use]
pub fn render_drive_page(user: &User, folders: &[FolderSummary], files: &[DriveFile]) -> String {
    let sidebar = render_sidebar(user, folders, "drive");
    let mut rows = String::new();
    for f in files {
        rows.push_str(&format!(
            r#"<tr><td><a href="/api/drive/files/{id}">{name}</a></td><td>{ct}</td><td>{size} B</td></tr>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            ct = encode_text(&f.content_type),
            size = f.size_bytes,
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan="3" class="muted">No Drive files uploaded yet. Upload via <code>POST /api/drive/files</code>.</td></tr>"#);
    }
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Drive — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <h1 style="margin-top:0">Drive Vault</h1>
      <div class="card">
        <table>
          <thead><tr><th>Filename</th><th>Type</th><th>Size</th></tr></thead>
          <tbody>{rows}</tbody>
        </table>
      </div>
    </main>
  </div>
</body>
</html>"#
    )
}

/// Renders the Admin overview page (users, branding, backup export).
#[must_use]
pub fn render_admin_page(
    user: &User,
    folders: &[FolderSummary],
    users: &[User],
    branding: Option<&DomainBranding>,
) -> String {
    let sidebar = render_sidebar(user, folders, "admin");
    let mut rows = String::new();
    for u in users {
        let role_label = if u.role == UserRole::Admin {
            "admin"
        } else {
            "member"
        };
        rows.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td>{}</td><td>{}</td></tr>",
            encode_text(&u.display_name),
            encode_text(&u.email),
            role_label,
        ));
    }
    let brand_summary = match branding {
        Some(b) => format!(
            "{} (accent: {})",
            encode_text(&b.app_name),
            encode_text(&b.accent_color)
        ),
        None => "Default mail-gol branding".to_owned(),
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Admin — mail-gol</title>
  <style>{BASE_CSS}</style>
</head>
<body>
  <div class="shell">
    {sidebar}
    <main class="main">
      <div class="topbar">
        <h1 style="margin:0">Admin</h1>
        <a class="btn btn-secondary" href="/api/admin/backup/export">Download JSON Backup</a>
      </div>
      <div class="card" style="padding:18px">
        <strong>Domain Branding:</strong> <span class="muted">{brand_summary}</span>
      </div>
      <div class="card">
        <table>
          <thead><tr><th>Name</th><th>Email</th><th>Role</th></tr></thead>
          <tbody>{rows}</tbody>
        </table>
      </div>
    </main>
  </div>
</body>
</html>"#
    )
}
