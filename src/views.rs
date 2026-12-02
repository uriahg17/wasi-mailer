//! Server-rendered HTML views for the `mail-gol` Milestone A shell.

use html_escape::encode_text;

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
.shell { display: grid; grid-template-columns: 240px 1fr; min-height: 100vh; }
.sidebar {
  background: var(--surface);
  border-right: 1px solid var(--border);
  padding: 20px 16px;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.brand { font-weight: 700; font-size: 1.1rem; letter-spacing: -0.02em; }
.folder-list { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 4px; }
.folder-link {
  display: flex;
  justify-content: space-between;
  padding: 8px 10px;
  border-radius: 6px;
  color: var(--ink);
}
.folder-link.active, .folder-link:hover { background: var(--accent-soft); text-decoration: none; }
.badge {
  background: var(--accent);
  color: #fff;
  font-size: 0.75rem;
  padding: 1px 7px;
  border-radius: 999px;
}
.main { padding: 24px 32px; max-width: 960px; }
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  overflow: hidden;
}
.msg-row {
  display: grid;
  grid-template-columns: 180px 1fr 90px;
  gap: 12px;
  padding: 14px 16px;
  border-bottom: 1px solid var(--border);
  color: var(--ink);
}
.msg-row:last-child { border-bottom: none; }
.msg-row.unread { font-weight: 600; background: #fcfcfb; }
.muted { color: var(--muted); font-size: 0.875rem; }
.login-wrap { max-width: 380px; margin: 10vh auto; padding: 28px; }
input[type=email], input[type=password] {
  width: 100%; padding: 10px 12px; margin: 6px 0 14px;
  border: 1px solid var(--border); border-radius: 6px; font-size: 0.95rem;
}
button {
  background: var(--accent); color: #fff; border: none; border-radius: 6px;
  padding: 10px 16px; font-weight: 600; cursor: pointer;
}
.att-list { list-style: none; padding: 0; display: flex; gap: 10px; flex-wrap: wrap; }
.att-pill {
  border: 1px solid var(--border); border-radius: 6px; padding: 6px 10px; background: var(--bg);
}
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
    <div class="brand" style="margin-bottom:8px">mail-gol</div>
    <p class="muted" style="margin-top:0">Pure-Rust WebAssembly Webmail</p>
    {err_html}
    <form method="post" action="/login">
      <label for="email">Email</label>
      <input id="email" name="email" type="email" required autocomplete="username" placeholder="alice@example.test">
      <label for="password">Password</label>
      <input id="password" name="password" type="password" required autocomplete="current-password">
      <button type="submit" style="width:100%">Sign in</button>
    </form>
  </main>
</body>
</html>"#
    )
}

fn render_sidebar(user: &User, folders: &[FolderSummary], active_folder: &str) -> String {
    let mut items = String::new();
    for f in folders {
        let active_cls = if f.slug == active_folder {
            " active"
        } else {
            ""
        };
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

    format!(
        r#"<aside class="sidebar">
  <div>
    <div class="brand">mail-gol</div>
    <div class="muted">{email}</div>
    <p style="margin:12px 0 0"><a href="/compose" style="display:block;text-align:center;background:var(--accent);color:#fff;padding:8px 12px;border-radius:6px;font-weight:600">Compose</a></p>
  </div>
  <nav><ul class="folder-list">{items}</ul></nav>
  <form method="post" action="/logout" style="margin-top:auto">
    <button type="submit" style="width:100%;background:#27272a">Sign out</button>
  </form>
</aside>"#,
        email = encode_text(&user.email),
    )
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
    let mut rows = String::new();
    if messages.is_empty() {
        rows.push_str(
            r#"<div style="padding:24px" class="muted">No messages in this folder.</div>"#,
        );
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
      <h1 style="margin-top:0;text-transform:capitalize">{folder}</h1>
      <div class="card">{rows}</div>
    </main>
  </div>
</body>
</html>"#,
        folder = encode_text(active_folder),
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
          <input id="to" name="to" type="text" required placeholder="bob@example.test" style="width:100%;padding:10px 12px;margin:6px 0 14px;border:1px solid var(--border);border-radius:6px">
          <label for="subject">Subject</label>
          <input id="subject" name="subject" type="text" required style="width:100%;padding:10px 12px;margin:6px 0 14px;border:1px solid var(--border);border-radius:6px">
          <label for="body_text">Message</label>
          <textarea id="body_text" name="body_text" rows="10" style="width:100%;padding:10px 12px;margin:6px 0 14px;border:1px solid var(--border);border-radius:6px;font-family:inherit"></textarea>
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
