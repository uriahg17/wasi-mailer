//! Public appointment booking and timezone-aware availability.

use std::collections::BTreeMap;

use chrono::{NaiveDate, NaiveTime, TimeZone, Timelike};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result, ValidationErrors};
use wasi_forge::validation::{Validate, finish_validation};

/// A time interval in the host's local weekly availability.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AvailabilityRange {
    /// Local opening time in `HH:MM`.
    pub start: String,
    /// Local closing time in `HH:MM`.
    pub end: String,
}

/// Weekly availability keyed by lowercase weekday names.
pub type WeeklyAvailability = BTreeMap<String, Vec<AvailabilityRange>>;

/// A host's public appointment type.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BookingEvent {
    /// Booking event identifier.
    pub id: String,
    /// Owning account identifier.
    pub user_id: String,
    /// Event title shown to visitors.
    pub title: String,
    /// Public event path segment.
    pub slug: String,
    /// Appointment length in minutes.
    pub duration_minutes: u16,
    /// Required padding around appointments in minutes.
    pub buffer_minutes: u16,
    /// Availability rules for each weekday.
    pub availability: WeeklyAvailability,
    /// Whether the event is publicly bookable.
    pub enabled: bool,
}

/// Input for creating or updating a booking event.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BookingEventInput {
    /// Event title shown to visitors.
    pub title: String,
    /// Public event path segment.
    pub slug: String,
    /// Appointment length in minutes.
    pub duration_minutes: u16,
    /// Required padding around appointments in minutes.
    #[serde(default)]
    pub buffer_minutes: u16,
    /// Availability rules for each weekday.
    pub availability: WeeklyAvailability,
    /// Whether the event is publicly bookable.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

/// Public event details needed to render and confirm a booking.
#[derive(Debug, Clone)]
pub struct PublicBookingEvent {
    /// Event definition.
    pub event: BookingEvent,
    /// Stable public account slug.
    pub user_slug: String,
    /// Host display name.
    pub host_name: String,
    /// Host notification address.
    pub host_email: String,
}

/// Existing event range that blocks availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyTime {
    /// Start Unix timestamp.
    pub starts_at: i64,
    /// End Unix timestamp.
    pub ends_at: i64,
}

/// One available appointment start and its visitor-local label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BookingSlot {
    /// Start Unix timestamp.
    pub starts_at: i64,
    /// End Unix timestamp.
    pub ends_at: i64,
    /// Time rendered in the visitor's timezone.
    pub local_time: String,
}

impl Validate for BookingEventInput {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if self.title.trim().is_empty() || self.title.len() > 120 {
            errors.add("title", "must be between 1 and 120 characters");
        }
        if self.slug.is_empty()
            || self.slug.len() > 80
            || !self
                .slug
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || self.slug.starts_with('-')
            || self.slug.ends_with('-')
        {
            errors.add("slug", "use lowercase letters, digits, and hyphens");
        }
        if !(5..=480).contains(&self.duration_minutes) {
            errors.add("duration_minutes", "must be between 5 and 480 minutes");
        }
        if self.buffer_minutes > 180 {
            errors.add("buffer_minutes", "must be no more than 180 minutes");
        }
        for (day, ranges) in &self.availability {
            if !matches!(
                day.as_str(),
                "monday" | "tuesday" | "wednesday" | "thursday" | "friday" | "saturday" | "sunday"
            ) {
                errors.add("availability", "contains an unknown weekday");
                break;
            }
            let mut previous_end = None;
            for range in ranges {
                let start = NaiveTime::parse_from_str(&range.start, "%H:%M");
                let end = NaiveTime::parse_from_str(&range.end, "%H:%M");
                let (Ok(start), Ok(end)) = (start, end) else {
                    errors.add("availability", "times must use HH:MM");
                    break;
                };
                if start >= end || previous_end.is_some_and(|previous| start < previous) {
                    errors.add("availability", "ranges must be ordered and non-overlapping");
                    break;
                }
                previous_end = Some(end);
            }
        }
        finish_validation(errors)
    }
}

/// Default weekday hours for a newly-created event type.
#[must_use]
pub fn default_availability() -> WeeklyAvailability {
    let weekdays = ["monday", "tuesday", "wednesday", "thursday", "friday"];
    weekdays
        .into_iter()
        .map(|day| {
            (
                day.to_owned(),
                vec![AvailabilityRange {
                    start: "09:00".to_owned(),
                    end: "17:00".to_owned(),
                }],
            )
        })
        .collect()
}

/// Creates or updates an event type owned by `user_id`.
pub async fn save_booking_event(
    db: &dyn Database,
    user_id: &str,
    id: Option<&str>,
    input: &BookingEventInput,
    now: i64,
) -> Result<BookingEvent> {
    input.validate()?;
    let availability = serde_json::to_string(&input.availability).map_err(|error| {
        ForgeError::Internal(format!("serialize booking availability: {error}"))
    })?;
    let id = match id {
        Some(id) => {
            let changed = db
                .execute(
                    "UPDATE booking_events SET title = ?, slug = ?, duration_minutes = ?,
                     buffer_minutes = ?, availability = ?, enabled = ?, updated_at = ?
                     WHERE id = ? AND user_id = ?",
                    &[
                        SqlValue::from(input.title.trim()),
                        SqlValue::from(input.slug.as_str()),
                        SqlValue::from(i64::from(input.duration_minutes)),
                        SqlValue::from(i64::from(input.buffer_minutes)),
                        SqlValue::from(availability.as_str()),
                        SqlValue::from(input.enabled),
                        SqlValue::from(now),
                        SqlValue::from(id),
                        SqlValue::from(user_id),
                    ],
                )
                .await?;
            if changed == 0 {
                return Err(ForgeError::NotFound("booking event not found".to_owned()));
            }
            id.to_owned()
        }
        None => {
            let id = generate_opaque_token("bkevt")?;
            db.execute(
                "INSERT INTO booking_events
                 (id, user_id, title, slug, duration_minutes, buffer_minutes, availability,
                  enabled, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(id.as_str()),
                    SqlValue::from(user_id),
                    SqlValue::from(input.title.trim()),
                    SqlValue::from(input.slug.as_str()),
                    SqlValue::from(i64::from(input.duration_minutes)),
                    SqlValue::from(i64::from(input.buffer_minutes)),
                    SqlValue::from(availability.as_str()),
                    SqlValue::from(input.enabled),
                    SqlValue::from(now),
                    SqlValue::from(now),
                ],
            )
            .await?;
            id
        }
    };
    Ok(BookingEvent {
        id,
        user_id: user_id.to_owned(),
        title: input.title.trim().to_owned(),
        slug: input.slug.clone(),
        duration_minutes: input.duration_minutes,
        buffer_minutes: input.buffer_minutes,
        availability: input.availability.clone(),
        enabled: input.enabled,
    })
}

/// Lists a user's event types.
pub async fn list_booking_events(db: &dyn Database, user_id: &str) -> Result<Vec<BookingEvent>> {
    let rows = db
        .query(
            "SELECT id, user_id, title, slug, duration_minutes, buffer_minutes, availability, enabled
             FROM booking_events WHERE user_id = ? ORDER BY created_at DESC, id",
            &[SqlValue::from(user_id)],
        )
        .await?;
    rows.into_iter().map(read_booking_event).collect()
}

/// Deletes an event type owned by `user_id`.
pub async fn delete_booking_event(db: &dyn Database, user_id: &str, id: &str) -> Result<bool> {
    Ok(db
        .execute(
            "DELETE FROM booking_events WHERE id = ? AND user_id = ?",
            &[SqlValue::from(id), SqlValue::from(user_id)],
        )
        .await?
        > 0)
}

/// Resolves an enabled public event from a stable account-ID-derived slug.
pub async fn find_public_booking_event(
    db: &dyn Database,
    user_slug: &str,
    event_slug: &str,
) -> Result<Option<PublicBookingEvent>> {
    let rows = db
        .query(
            "SELECT b.id, b.user_id, b.title, b.slug, b.duration_minutes, b.buffer_minutes,
                    b.availability, b.enabled, u.display_name AS host_name, u.email AS host_email,
                    u.booking_slug
             FROM booking_events b JOIN users u ON u.id = b.user_id
             WHERE b.slug = ? AND b.enabled = TRUE",
            &[SqlValue::from(event_slug)],
        )
        .await?;
    for row in rows {
        let user_id = row.text("user_id")?;
        let current_slug = match row
            .opt_text("booking_slug")?
            .filter(|slug| !slug.is_empty())
        {
            Some(slug) => slug,
            None => ensure_booking_slug(db, &user_id).await?,
        };
        if user_slug != current_slug && public_user_slug(&user_id) != user_slug {
            continue;
        }
        let host_name = row.text("host_name")?;
        let host_email = row.text("host_email")?;
        return Ok(Some(PublicBookingEvent {
            event: read_booking_event(row)?,
            user_slug: current_slug,
            host_name,
            host_email,
        }));
    }
    Ok(None)
}

/// Builds the stable public path segment from the opaque user ID.
#[must_use]
pub fn public_user_slug(user_id: &str) -> String {
    user_id
        .strip_prefix("usr_")
        .unwrap_or(user_id)
        .to_ascii_lowercase()
}

/// Creates a unique URL slug from a display name, adding a stable suffix on collision.
pub async fn ensure_booking_slug(db: &dyn Database, user_id: &str) -> Result<String> {
    let Some(user) = db
        .query_one(
            "SELECT display_name, booking_slug FROM users WHERE id = ?",
            &[SqlValue::from(user_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("user not found".to_owned()));
    };
    if let Some(slug) = user
        .opt_text("booking_slug")?
        .filter(|slug| !slug.is_empty())
    {
        return Ok(slug);
    }
    let base = slugify_display_name(&user.text("display_name")?);
    let base = if base.is_empty() {
        "user".to_owned()
    } else {
        base
    };
    let suffix = user_id
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    for candidate in [base.clone(), format!("{base}-{suffix}")] {
        if db
            .query_one(
                "SELECT id FROM users WHERE booking_slug = ? AND id <> ?",
                &[SqlValue::from(candidate.as_str()), SqlValue::from(user_id)],
            )
            .await?
            .is_some()
        {
            continue;
        }
        db.execute(
            "UPDATE users SET booking_slug = ? WHERE id = ? AND booking_slug IS NULL",
            &[SqlValue::from(candidate.as_str()), SqlValue::from(user_id)],
        )
        .await?;
        return Ok(candidate);
    }
    Err(ForgeError::Conflict(
        "could not create a unique booking slug".to_owned(),
    ))
}

/// Slugifies a user-facing display name.
#[must_use]
pub fn slugify_display_name(name: &str) -> String {
    let mut slug = String::new();
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// Loads existing event ranges overlapping a UTC interval.
pub async fn load_busy_times(
    db: &dyn Database,
    user_id: &str,
    from: i64,
    to: i64,
) -> Result<Vec<BusyTime>> {
    let rows = db
        .query(
            "SELECT starts_at, ends_at FROM calendar_events
             WHERE user_id = ? AND starts_at < ? AND ends_at > ?",
            &[
                SqlValue::from(user_id),
                SqlValue::from(to),
                SqlValue::from(from),
            ],
        )
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(BusyTime {
                starts_at: row.i64("starts_at")?,
                ends_at: row.i64("ends_at")?,
            })
        })
        .collect()
}

/// Computes slots for the visitor's local date using the host's availability timezone.
pub fn compute_slots(
    availability: &WeeklyAvailability,
    visitor_date: NaiveDate,
    host_timezone: Tz,
    visitor_timezone: Tz,
    duration_minutes: u16,
    buffer_minutes: u16,
    busy_times: &[BusyTime],
) -> Vec<BookingSlot> {
    let Some((visitor_start, visitor_end)) = local_day_bounds(visitor_date, visitor_timezone)
    else {
        return Vec::new();
    };
    let Some(first_host_date) = chrono::DateTime::<chrono::Utc>::from_timestamp(visitor_start, 0)
        .map(|instant| instant.with_timezone(&host_timezone).date_naive())
    else {
        return Vec::new();
    };
    let Some(last_host_date) =
        chrono::DateTime::<chrono::Utc>::from_timestamp(visitor_end.saturating_sub(1), 0)
            .map(|instant| instant.with_timezone(&host_timezone).date_naive())
    else {
        return Vec::new();
    };
    let duration = i64::from(duration_minutes) * 60;
    let buffer = i64::from(buffer_minutes) * 60;
    let step = i64::from(duration_minutes.saturating_add(buffer_minutes).max(5)) * 60;
    let mut slots = Vec::new();
    let mut host_date = first_host_date;
    while host_date <= last_host_date {
        let day = host_date.format("%A").to_string().to_ascii_lowercase();
        if let Some(ranges) = availability.get(&day) {
            for range in ranges {
                let (Ok(start_time), Ok(end_time)) = (
                    NaiveTime::parse_from_str(&range.start, "%H:%M"),
                    NaiveTime::parse_from_str(&range.end, "%H:%M"),
                ) else {
                    continue;
                };
                let Some(window_start) =
                    resolve_local(host_timezone, host_date.and_time(start_time), false)
                else {
                    continue;
                };
                let Some(window_end) =
                    resolve_local(host_timezone, host_date.and_time(end_time), true)
                else {
                    continue;
                };
                let first_minute = i64::from(start_time.num_seconds_from_midnight() / 60);
                let last_minute = i64::from(end_time.num_seconds_from_midnight() / 60);
                let mut minute = first_minute;
                while minute + i64::from(duration_minutes) <= last_minute {
                    let current_minute = minute;
                    let Ok(local_minute) = u32::try_from(current_minute) else {
                        break;
                    };
                    let Some(local_start) =
                        NaiveTime::from_num_seconds_from_midnight_opt(local_minute * 60, 0)
                    else {
                        break;
                    };
                    if let Some(starts_at) =
                        resolve_local(host_timezone, host_date.and_time(local_start), false)
                    {
                        let ends_at = starts_at.saturating_add(duration);
                        let buffered_start = starts_at.saturating_sub(buffer);
                        let buffered_end = ends_at.saturating_add(buffer);
                        if starts_at >= window_start
                            && ends_at <= window_end
                            && starts_at >= visitor_start
                            && starts_at < visitor_end
                            && !busy_times.iter().any(|busy| {
                                buffered_start < busy.ends_at && buffered_end > busy.starts_at
                            })
                        {
                            let local_time =
                                chrono::DateTime::<chrono::Utc>::from_timestamp(starts_at, 0)
                                    .map(|instant| {
                                        instant
                                            .with_timezone(&visitor_timezone)
                                            .format("%-I:%M %p")
                                            .to_string()
                                    })
                                    .unwrap_or_default();
                            slots.push(BookingSlot {
                                starts_at,
                                ends_at,
                                local_time,
                            });
                        }
                    }
                    let next = current_minute.saturating_add(step / 60);
                    if next <= current_minute {
                        break;
                    }
                    minute = next;
                }
            }
        }
        let Some(next_date) = host_date.succ_opt() else {
            break;
        };
        host_date = next_date;
    }
    slots.sort_by_key(|slot| slot.starts_at);
    slots.dedup_by_key(|slot| slot.starts_at);
    slots
}

/// UTC interval covering a local calendar day, including DST transitions.
pub fn local_day_bounds(date: NaiveDate, timezone: Tz) -> Option<(i64, i64)> {
    let start = resolve_local(timezone, date.and_hms_opt(0, 0, 0)?, false)?;
    let next = date.succ_opt()?;
    let end = resolve_local(timezone, next.and_hms_opt(0, 0, 0)?, true)?;
    Some((start, end))
}

fn resolve_local(timezone: Tz, local: chrono::NaiveDateTime, latest: bool) -> Option<i64> {
    match timezone.from_local_datetime(&local) {
        chrono::LocalResult::Single(value) => Some(value.timestamp()),
        chrono::LocalResult::Ambiguous(first, second) => Some(if latest {
            first.max(second).timestamp()
        } else {
            first.min(second).timestamp()
        }),
        chrono::LocalResult::None => None,
    }
}

fn read_booking_event(row: wasi_forge::db::Row) -> Result<BookingEvent> {
    let availability: WeeklyAvailability = serde_json::from_str(&row.text("availability")?)
        .map_err(|error| ForgeError::Internal(format!("parse booking availability: {error}")))?;
    Ok(BookingEvent {
        id: row.text("id")?,
        user_id: row.text("user_id")?,
        title: row.text("title")?,
        slug: row.text("slug")?,
        duration_minutes: u16::try_from(row.i64("duration_minutes")?).unwrap_or(0),
        buffer_minutes: u16::try_from(row.i64("buffer_minutes")?).unwrap_or(0),
        availability,
        enabled: row.bool("enabled")?,
    })
}

fn default_enabled() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone};
    use chrono_tz::America::New_York;

    use super::{AvailabilityRange, BusyTime, WeeklyAvailability, compute_slots};

    fn hours(start: &str, end: &str) -> WeeklyAvailability {
        [(
            "sunday".to_owned(),
            vec![AvailabilityRange {
                start: start.to_owned(),
                end: end.to_owned(),
            }],
        )]
        .into_iter()
        .collect()
    }

    #[test]
    #[expect(clippy::expect_used, reason = "fixed dates in the DST regression test")]
    fn slot_computation_skips_nonexistent_dst_times_and_deduplicates_fall_back() {
        let spring = compute_slots(
            &hours("01:00", "04:00"),
            NaiveDate::from_ymd_opt(2025, 3, 9).expect("spring date"),
            New_York,
            New_York,
            30,
            0,
            &[],
        );
        assert!(spring.iter().all(|slot| !slot.local_time.starts_with("2:")));
        assert!(spring.iter().any(|slot| slot.local_time == "1:30 AM"));
        assert!(spring.iter().any(|slot| slot.local_time == "3:00 AM"));

        let fall = compute_slots(
            &hours("01:00", "02:00"),
            NaiveDate::from_ymd_opt(2025, 11, 2).expect("fall date"),
            New_York,
            New_York,
            30,
            0,
            &[],
        );
        assert_eq!(
            fall.iter()
                .filter(|slot| slot.local_time == "1:00 AM")
                .count(),
            1
        );
    }

    #[test]
    #[expect(
        clippy::expect_used,
        reason = "fixed dates in the buffer regression test"
    )]
    fn slot_computation_applies_buffers_and_existing_event_overlap() {
        let availability = hours("09:00", "12:00");
        let date = NaiveDate::from_ymd_opt(2025, 1, 5).expect("test date");
        let busy_start = New_York
            .with_ymd_and_hms(2025, 1, 5, 9, 15, 0)
            .single()
            .expect("unambiguous busy time")
            .timestamp();
        let slots = compute_slots(
            &availability,
            date,
            New_York,
            New_York,
            30,
            15,
            &[BusyTime {
                starts_at: busy_start,
                ends_at: busy_start + 15 * 60,
            }],
        );
        assert!(
            slots
                .windows(2)
                .all(|pair| { pair[1].starts_at - pair[0].ends_at >= 15 * 60 })
        );
        assert!(slots.iter().all(|slot| {
            !(slot.starts_at.saturating_sub(15 * 60) < busy_start + 15 * 60
                && slot.ends_at.saturating_add(15 * 60) > busy_start)
        }));
    }

    #[test]
    #[expect(
        clippy::expect_used,
        reason = "fixed date in the visitor timezone test"
    )]
    fn slots_are_displayed_in_the_visitor_timezone() {
        let monday_hours = [(
            "monday".to_owned(),
            vec![AvailabilityRange {
                start: "09:00".to_owned(),
                end: "10:00".to_owned(),
            }],
        )]
        .into_iter()
        .collect();
        let slots = compute_slots(
            &monday_hours,
            NaiveDate::from_ymd_opt(2030, 1, 7).expect("Monday date"),
            New_York,
            chrono_tz::America::Los_Angeles,
            30,
            0,
            &[],
        );
        assert_eq!(
            slots.first().map(|slot| slot.local_time.as_str()),
            Some("6:00 AM")
        );
    }
}
