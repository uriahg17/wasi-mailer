//! Contact views.

use std::collections::BTreeMap;

use super::icons::*;
use super::shell::{ShellContext, avatar_tone, initials, render_shell_page};
use crate::pim::Contact;
use html_escape::encode_text;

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
        let avatar_url = c.avatar_url.as_deref().unwrap_or("");
        let active_cls = if idx == 0 { " active" } else { "" };
        let org_pill = if org.is_empty() {
            String::new()
        } else {
            format!(r#"<span class="crm-org-pill">{}</span>"#, encode_text(org))
        };
        rows.push_str(&format!(
            r#"<div class="crm-row{active_cls}" data-crm-id="{id}" data-crm-name="{name}" data-crm-email="{email}" data-crm-phone="{phone}" data-crm-org="{org}" data-crm-notes="{notes}" data-crm-init="{init}" data-crm-tone="{tone}" data-crm-avatar="{avatar}" data-crm-blocked="{blocked}">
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
            avatar = encode_text(avatar_url),
            blocked = if c.is_blocked { "1" } else { "0" },
        ));
    }

    let first_inspector = if let Some(c) = contacts.first() {
        let init = encode_text(&initials(&c.full_name)).into_owned();
        let tone = avatar_tone(&c.full_name);
        let email = c.email.as_deref().unwrap_or("");
        let phone = c.phone.as_deref().unwrap_or("");
        let org = c.organization.as_deref().unwrap_or("");
        let notes = c.notes.as_deref().unwrap_or("");
        let avatar_url = c.avatar_url.as_deref().unwrap_or("");
        let unblock_hidden = if c.is_blocked { "" } else { "hidden" };
        format!(
            r#"<div id="crm-inspector-body" data-active-id="{id}" data-avatar="{avatar}">
  <div class="crm-inspector-head"><strong>Contact details</strong><button type="button" class="ico-btn sm" data-close-crm-inspector title="Close contact details" aria-label="Close contact details">{ICO_X}</button></div>
  <div class="crm-hero">
    <span class="avatar lg {tone}" id="crm-det-avatar">{init}</span>
    <h2 class="crm-hero-name" id="crm-det-name">{name}</h2>
    <div class="crm-hero-org" id="crm-det-org">{org}</div>
    <div class="crm-quick-actions">
      <a class="crm-action-circle" id="crm-det-email-link" href="/compose?to={email}" title="Email">{ICO_MAIL}</a>
      <button type="button" class="crm-action-circle" id="crm-det-copy" title="Copy email">{ICO_COPY}</button>
      <a class="crm-action-circle" href="/calendar" title="Schedule meeting">{ICO_CALENDAR}</a>
      <button type="button" class="crm-action-circle" id="crm-avatar-upload" title="Upload avatar" aria-label="Upload avatar">{ICO_UPLOAD}</button>
      <button type="button" class="crm-action-circle danger" id="crm-det-delete" title="Delete contact">{ICO_TRASH}</button>
      <button type="button" class="crm-action-circle" id="crm-det-unblock" data-contact-unblock="{id}" title="Unblock sender" aria-label="Unblock sender" {unblock_hidden}>{ICO_SHIELD}</button>
    </div>
  </div>
  <input id="crm-avatar-input" type="file" accept="image/png,image/jpeg,image/webp,image/gif" hidden>
  <form id="crm-edit-form" class="crm-field-group" style="margin-top:14px">
    <div><label class="crm-field-label">Full name</label><input class="crm-inline-input" id="crm-ed-name" value="{name}" aria-label="Full name"></div>
    <div><label class="crm-field-label">Email</label><input class="crm-inline-input" id="crm-ed-email" type="email" value="{email}" aria-label="Email"></div>
    <div><label class="crm-field-label">Phone</label><input class="crm-inline-input" id="crm-ed-phone" value="{phone}" aria-label="Phone"></div>
    <div><label class="crm-field-label">Organization</label><input class="crm-inline-input" id="crm-ed-org" value="{org}" aria-label="Organization"></div>
    <div><label class="crm-field-label">Notes</label><textarea class="crm-notes-area" id="crm-ed-notes" placeholder="Add private notes…" aria-label="Notes">{notes}</textarea></div>
    <div style="display:flex;align-items:center;justify-content:space-between">
      <span class="crm-save-status" id="crm-save-status"></span>
      <button type="submit" class="ico-btn accent-pill" title="Save" aria-label="Save">{ICO_CHECK}</button>
    </div>
  </form>
  <section class="crm-field-group" style="margin-top:18px">
    <div class="crm-field-label">Recent emails</div>
    <div id="crm-recent-emails" class="crm-recent-emails"><span class="crm-save-status">Loading…</span></div>
  </section>
</div>"#,
            id = encode_text(&c.id),
            name = encode_text(&c.full_name),
            email = encode_text(email),
            phone = encode_text(phone),
            org = encode_text(org),
            notes = encode_text(notes),
            avatar = encode_text(avatar_url),
            unblock_hidden = unblock_hidden,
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
        <input class="crm-search-input" id="crm-search-input" type="search" placeholder="Filter by name, email, or company…" aria-label="Filter contacts">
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
    <button type="button" class="crm-inspector-backdrop" data-close-crm-inspector aria-label="Close contact details"></button>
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
