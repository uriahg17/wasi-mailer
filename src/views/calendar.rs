//! Calendar views.

use super::icons::*;
use super::shell::{ShellContext, render_shell_page};
use crate::pim::CalendarEvent;
use html_escape::encode_text;

/// Renders the V7 Fantastical Calendar (Natural-Language Quick-Add + Live Token Chips + Month Grid + Chronological Agenda).
#[must_use]
pub fn render_calendar_page(
    ctx: &ShellContext<'_>,
    events: &[CalendarEvent],
    booking_user_slug: &str,
) -> String {
    let events_json = serde_json::to_string(events).unwrap_or_else(|_| "[]".to_owned());
    let availability_default =
        serde_json::to_string(&crate::booking::default_availability()).unwrap_or_default();
    let dot_cls = ["dot-blue", "dot-purple", "dot-green", "dot-amber"];
    let mut agenda = String::new();
    for (idx, e) in events.iter().enumerate() {
        let dc = dot_cls[idx % dot_cls.len()];
        let loc = e.location.as_deref().unwrap_or("");
        let reminder_icon = if e.reminder_minutes > 0 {
            ICO_BELL_FILLED
        } else {
            ICO_BELL
        };
        let reminder_options = reminder_options();
        agenda.push_str(&format!(
            r#"<div class="agenda-item" data-event-id="{id}" data-start-ts="{start}">
  <span class="agenda-item-dot {dc}"></span>
  <span class="agenda-item-time" data-time-only="{start}"></span>
  <div class="agenda-item-body">
    <div class="agenda-item-title">{title}</div>
    <div class="agenda-item-sub"><span data-ts="{start}"></span>{loc_sep}{loc}</div>
  </div>
  <div class="calendar-reminder-picker" data-reminder-picker data-reminder-event="{id}" data-reminder-value="{minutes}">
    <button type="button" class="ico-btn sm reminder-trigger" data-reminder-open aria-haspopup="menu" aria-expanded="false" aria-label="Set event reminder" title="Set event reminder">{reminder_icon}</button>
    <div class="reminder-menu" role="menu" aria-label="Choose reminder" data-reminder-menu hidden>{reminder_options}</div>
  </div>
  <button type="button" class="ico-btn sm danger" data-delete-event="{id}" title="Delete event" aria-label="Delete event">{ICO_TRASH}</button>
</div>"#,
            id = encode_text(&e.id),
            start = e.starts_at,
            title = encode_text(&e.title),
            loc_sep = if loc.is_empty() { "" } else { " · " },
            loc = encode_text(loc),
            minutes = e.reminder_minutes,
            reminder_icon = reminder_icon,
            reminder_options = reminder_options,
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

  <nav class="calendar-tabs" aria-label="Calendar sections">
    <a href="/calendar" id="calendar-events-tab" class="calendar-tab">Calendar</a>
    <a href="/calendar?tab=booking" id="calendar-booking-tab" class="calendar-tab">Booking</a>
  </nav>

  <div id="calendar-view-panel">
  <div class="fan-wrap">
    <form class="fan-nl-bar" id="fan-nl-form">
      <div class="fan-nl-input-row">
        {ICO_CALENDAR}
        <input class="fan-nl-input" id="fan-nl-input" type="text" placeholder='Try "Lunch with Dana tomorrow 12pm at Cafe" and press Enter…' autocomplete="off" aria-label="Quick add event">
        <div class="calendar-reminder-picker" data-reminder-picker data-reminder-value="0">
          <input type="hidden" id="cal-reminder-picker" value="0">
          <button type="button" class="ico-btn sm reminder-trigger" data-reminder-open aria-haspopup="menu" aria-expanded="false" aria-label="Set event reminder" title="Set event reminder">{ICO_BELL}</button>
          <div class="reminder-menu" role="menu" aria-label="Choose reminder" data-reminder-menu hidden>{new_reminder_options}</div>
        </div>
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
  </div>
  <section id="calendar-booking-panel" class="booking-manager" data-booking-user="{booking_user_slug}" hidden>
    <header class="booking-manager-head">
      <div><h2>Booking event types</h2><p>Share a link so people can book time with you.</p></div>
      <button type="button" class="ico-btn accent-pill" id="booking-new-event" title="New event type" aria-label="New event type">{ICO_PLUS}</button>
    </header>
    <form id="booking-slug-form" class="booking-slug-form">
      <label>Public booking URL<input name="slug" value="{booking_user_slug}" maxlength="80" pattern="[a-z0-9-]+" required></label>
      <button type="submit" class="ico-btn" title="Save public URL" aria-label="Save public URL">{ICO_CHECKLIST}</button>
      <span id="booking-slug-status" class="booking-muted" role="status"></span>
    </form>
    <div id="booking-event-cards" class="booking-event-cards"><p class="booking-muted">Loading event types…</p></div>
    <form id="booking-event-form" class="booking-editor" hidden>
      <input type="hidden" name="id">
      <div class="booking-editor-grid">
        <label>Title<input name="title" maxlength="120" required></label>
        <label>Link slug<input name="slug" maxlength="80" pattern="[a-z0-9-]+" required></label>
        <label>Duration (minutes)<input name="duration_minutes" type="number" min="5" max="480" value="30" required></label>
        <label>Buffer (minutes)<input name="buffer_minutes" type="number" min="0" max="180" value="0" required></label>
      </div>
      <label>Weekly availability (JSON)
        <textarea name="availability" rows="6" spellcheck="false">{availability_default}</textarea>
      </label>
      <label class="booking-enabled"><input name="enabled" type="checkbox" checked> Available for booking</label>
      <div class="booking-editor-actions">
        <button type="button" class="ico-btn" id="booking-cancel-edit" title="Cancel" aria-label="Cancel">{ICO_X}</button>
        <button type="submit" class="ico-btn accent-pill" title="Save event type" aria-label="Save event type">{ICO_PLUS}</button>
      </div>
      <p id="booking-editor-status" role="status" class="booking-muted"></p>
    </form>
  </section>
</main>"#,
        cnt = events.len(),
        events_json = encode_text(&events_json),
        booking_user_slug = encode_text(booking_user_slug),
        availability_default = encode_text(&availability_default),
        new_reminder_options = reminder_options(),
    );
    render_shell_page(ctx, "Calendar", &content)
}

fn reminder_options() -> String {
    let mut options = String::new();
    for (minutes, label) in [
        ("0", "None"),
        ("5", "5 min"),
        ("10", "10 min"),
        ("30", "30 min"),
        ("60", "60 min"),
    ] {
        options.push_str(&format!(
            r#"<button type="button" role="menuitemradio" aria-checked="false" data-reminder-choice="{minutes}">{label}</button>"#
        ));
    }
    options
}
