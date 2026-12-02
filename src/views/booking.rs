//! Public booking pages.

use crate::booking::PublicBookingEvent;
use html_escape::encode_text;

/// Renders an unauthenticated appointment booking page.
#[must_use]
pub fn render_public_booking_page(booking: &PublicBookingEvent, user_slug: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{title} · Book a time</title>
  <link rel="stylesheet" href="/static/app.css">
  <script defer src="/static/app.js"></script>
</head>
<body class="public-booking-body">
  <main class="public-booking" data-booking-user="{user_slug}" data-booking-event="{event_slug}">
    <header class="booking-brand"><span class="booking-brand-mark">m</span><span>mail-gol</span></header>
    <section class="booking-card">
      <div class="booking-host">{host}</div>
      <h1>{title}</h1>
      <p class="booking-duration">{duration} minutes · {host}</p>
      <p class="booking-description">Choose a day and time that works for you.</p>
      <div class="booking-form-grid">
        <label for="booking-date">Date</label>
        <input id="booking-date" type="date" value="" required>
        <label for="booking-timezone">Your time zone</label>
        <input id="booking-timezone" type="text" autocomplete="off" placeholder="America/New_York">
      </div>
      <div id="booking-slots" class="booking-slots" aria-live="polite">
        <p class="booking-muted">Choose a date to see available times.</p>
      </div>
      <form id="public-booking-form" class="booking-guest-form">
        <label for="booking-guest-name">Your name</label>
        <input id="booking-guest-name" name="name" maxlength="120" required>
        <label for="booking-guest-email">Email address</label>
        <input id="booking-guest-email" name="email" type="email" maxlength="254" required>
        <label class="booking-honeypot" aria-hidden="true">Leave this field empty
          <input name="website" tabindex="-1" autocomplete="off">
        </label>
        <button type="submit" class="pill-btn primary" id="booking-submit" disabled>Confirm booking</button>
        <p id="booking-status" role="status" class="booking-muted"></p>
      </form>
      <section id="booking-confirmation" class="booking-confirmation" hidden>
        <span class="booking-confirmation-icon" aria-hidden="true">✓</span>
        <h2>You're booked</h2>
        <p>A calendar invitation has been emailed to you and {host}.</p>
      </section>
    </section>
  </main>
</body>
</html>"#,
        title = encode_text(&booking.event.title),
        user_slug = encode_text(user_slug),
        event_slug = encode_text(&booking.event.slug),
        host = encode_text(&booking.host_name),
        duration = booking.event.duration_minutes,
    )
}
