//! Personal Information Management (Contacts + Calendar) with vCard 4.0 and iCalendar RFC 5545 export.

use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{Result, ValidationErrors};
use wasi_forge::validation::{Validate, finish_validation, is_valid_email};

/// Contact record owned by a single user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    /// Contact ID.
    pub id: String,
    /// Full display name.
    pub full_name: String,
    /// Optional email address.
    pub email: Option<String>,
    /// Optional phone number.
    pub phone: Option<String>,
    /// Optional organization.
    pub organization: Option<String>,
    /// Optional notes.
    pub notes: Option<String>,
    /// Whether inbound messages from this sender belong in Spam.
    pub is_blocked: bool,
    /// Whether this contact has an uploaded avatar.
    pub avatar_url: Option<String>,
    /// Most recent inbound or outbound contact timestamp.
    pub last_contacted_at: Option<i64>,
}

/// Request payload for creating a contact.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ContactInput {
    /// Full display name.
    pub full_name: String,
    /// Optional email address.
    #[serde(default)]
    pub email: Option<String>,
    /// Optional phone number.
    #[serde(default)]
    pub phone: Option<String>,
    /// Optional organization.
    #[serde(default)]
    pub organization: Option<String>,
    /// Optional notes.
    #[serde(default)]
    pub notes: Option<String>,
}

impl Validate for ContactInput {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if self.full_name.trim().is_empty() {
            errors.add("full_name", "full_name is required");
        }
        if let Some(ref email) = self.email
            && !email.trim().is_empty()
            && !is_valid_email(email)
        {
            errors.add("email", "invalid email address");
        }
        finish_validation(errors)
    }
}

/// Creates a contact owned by `user_id`.
pub async fn create_contact(
    db: &dyn Database,
    user_id: &str,
    input: &ContactInput,
    now_unix: i64,
) -> Result<Contact> {
    input.validate()?;
    let id = generate_opaque_token("cnt")?;
    let email = input
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let phone = input
        .phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let org = input
        .organization
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let notes = input
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    db.execute(
        "INSERT INTO contacts (id, user_id, full_name, email, phone, organization, notes, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(input.full_name.trim()),
            SqlValue::from(email.clone()),
            SqlValue::from(phone.clone()),
            SqlValue::from(org.clone()),
            SqlValue::from(notes.clone()),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(Contact {
        id,
        full_name: input.full_name.trim().to_owned(),
        email,
        phone,
        organization: org,
        notes,
        is_blocked: false,
        avatar_url: None,
        last_contacted_at: None,
    })
}

/// Updates an existing contact owned by `user_id`.
pub async fn update_contact(
    db: &dyn Database,
    user_id: &str,
    contact_id: &str,
    input: &ContactInput,
    now_unix: i64,
) -> Result<Option<Contact>> {
    input.validate()?;
    let email = input
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let phone = input
        .phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let org = input
        .organization
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let notes = input
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let affected = db
        .execute(
            "UPDATE contacts
             SET full_name = ?, email = ?, phone = ?, organization = ?, notes = ?, updated_at = ?
             WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(input.full_name.trim()),
                SqlValue::from(email.clone()),
                SqlValue::from(phone.clone()),
                SqlValue::from(org.clone()),
                SqlValue::from(notes.clone()),
                SqlValue::from(now_unix),
                SqlValue::from(contact_id),
                SqlValue::from(user_id),
            ],
        )
        .await?;
    if affected == 0 {
        return Ok(None);
    }
    let metadata = db
        .query_one(
            "SELECT is_blocked, avatar_key, last_contacted_at FROM contacts
             WHERE id = ? AND user_id = ?",
            &[SqlValue::from(contact_id), SqlValue::from(user_id)],
        )
        .await?;
    Ok(Some(Contact {
        id: contact_id.to_owned(),
        full_name: input.full_name.trim().to_owned(),
        email,
        phone,
        organization: org,
        notes,
        is_blocked: metadata
            .as_ref()
            .map(|row| row.bool("is_blocked"))
            .transpose()?
            .unwrap_or(false),
        avatar_url: metadata
            .as_ref()
            .map(|row| row.opt_text("avatar_key"))
            .transpose()?
            .flatten()
            .map(|_| format!("/api/contacts/{contact_id}/avatar")),
        last_contacted_at: metadata
            .as_ref()
            .map(|row| row.opt_i64("last_contacted_at"))
            .transpose()?
            .flatten(),
    }))
}

/// Lists all contacts owned by `user_id`.
pub async fn list_contacts(db: &dyn Database, user_id: &str) -> Result<Vec<Contact>> {
    let rows = db
        .query(
            "SELECT id, full_name, email, phone, organization, notes, is_blocked,
                    avatar_key, last_contacted_at
             FROM contacts
             WHERE user_id = ?
             ORDER BY full_name ASC, id ASC",
            &[SqlValue::from(user_id)],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id = r.text("id")?;
        let avatar_key = r.opt_text("avatar_key")?;
        out.push(Contact {
            id: id.clone(),
            full_name: r.text("full_name")?,
            email: r.opt_text("email")?,
            phone: r.opt_text("phone")?,
            organization: r.opt_text("organization")?,
            notes: r.opt_text("notes")?,
            is_blocked: r.bool("is_blocked")?,
            avatar_url: avatar_key.map(|_| format!("/api/contacts/{id}/avatar")),
            last_contacted_at: r.opt_i64("last_contacted_at")?,
        });
    }
    Ok(out)
}

/// Blocks or unblocks a contact owned by `user_id`.
pub async fn set_contact_blocked(
    db: &dyn Database,
    user_id: &str,
    contact_id: &str,
    blocked: bool,
    now_unix: i64,
) -> Result<bool> {
    let affected = db
        .execute(
            "UPDATE contacts SET is_blocked = ?, updated_at = ? WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(blocked),
                SqlValue::from(now_unix),
                SqlValue::from(contact_id),
                SqlValue::from(user_id),
            ],
        )
        .await?;
    Ok(affected > 0)
}

/// Blocks a sender for the user, creating a contact record when needed.
pub async fn block_sender_for_user(
    db: &dyn Database,
    user_id: &str,
    full_name: &str,
    email: &str,
    now_unix: i64,
) -> Result<()> {
    let email = email.trim().to_ascii_lowercase();
    if email.is_empty() || !is_valid_email(&email) {
        return Err(wasi_forge::error::ForgeError::BadRequest(
            "sender address is invalid".to_owned(),
        ));
    }
    if let Some(row) = db
        .query_one(
            "SELECT id FROM contacts WHERE user_id = ? AND LOWER(email) = ? LIMIT 1",
            &[SqlValue::from(user_id), SqlValue::from(email.as_str())],
        )
        .await?
    {
        db.execute(
            "UPDATE contacts SET is_blocked = 1, last_contacted_at = ?, updated_at = ? WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(now_unix),
                SqlValue::from(now_unix),
                SqlValue::from(row.text("id")?),
                SqlValue::from(user_id),
            ],
        )
        .await?;
        return Ok(());
    }
    let id = generate_opaque_token("cnt")?;
    let name = if full_name.trim().is_empty() {
        email.clone()
    } else {
        full_name.trim().to_owned()
    };
    db.execute(
        "INSERT INTO contacts
            (id, user_id, full_name, email, is_blocked, last_contacted_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, 1, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(name),
            SqlValue::from(email),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    Ok(())
}

/// Minimal email data shown in a contact's inspector.
#[derive(Debug, Clone, Serialize)]
pub struct ContactRecentEmail {
    /// Message ID.
    pub id: String,
    /// Message subject.
    pub subject: String,
    /// Sender address.
    pub sender_address: String,
    /// Message timestamp.
    pub received_at: i64,
}

/// Updates or inserts an email contact and records when communication occurred.
pub async fn upsert_contact_from_message(
    db: &dyn Database,
    user_id: &str,
    full_name: &str,
    email: &str,
    contacted_at: i64,
) -> Result<()> {
    let email = email.trim().to_ascii_lowercase();
    if !is_valid_email(&email) {
        return Ok(());
    }
    if let Some(row) = db
        .query_one(
            "SELECT id FROM contacts WHERE user_id = ? AND LOWER(email) = ? LIMIT 1",
            &[SqlValue::from(user_id), SqlValue::from(email.as_str())],
        )
        .await?
    {
        db.execute(
            "UPDATE contacts SET last_contacted_at = ?, updated_at = ? WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(contacted_at),
                SqlValue::from(contacted_at),
                SqlValue::from(row.text("id")?),
                SqlValue::from(user_id),
            ],
        )
        .await?;
        return Ok(());
    }
    let id = generate_opaque_token("cnt")?;
    let name = if full_name.trim().is_empty() {
        email.as_str()
    } else {
        full_name.trim()
    };
    db.execute(
        "INSERT INTO contacts
            (id, user_id, full_name, email, last_contacted_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(name),
            SqlValue::from(email.as_str()),
            SqlValue::from(contacted_at),
            SqlValue::from(contacted_at),
            SqlValue::from(contacted_at),
        ],
    )
    .await?;
    Ok(())
}

/// Lists recent messages involving a contact in mailboxes accessible to `user_id`.
pub async fn list_contact_recent_emails(
    db: &dyn Database,
    user_id: &str,
    email: &str,
) -> Result<Vec<ContactRecentEmail>> {
    let email_pattern = format!("%{}%", email.trim().to_ascii_lowercase());
    let rows = db
        .query(
            "SELECT m.id, m.subject, m.sender_address, m.received_at
             FROM messages m
             JOIN mailbox_members mm ON mm.mailbox_id = m.mailbox_id
             WHERE mm.user_id = ?
               AND (LOWER(m.sender_address) = LOWER(?)
                    OR LOWER(m.recipient_addresses) LIKE ?
                    OR LOWER(m.cc_addresses) LIKE ?
                    OR LOWER(m.bcc_addresses) LIKE ?)
             ORDER BY m.received_at DESC, m.id DESC
             LIMIT 10",
            &[
                SqlValue::from(user_id),
                SqlValue::from(email),
                SqlValue::from(email_pattern.as_str()),
                SqlValue::from(email_pattern.as_str()),
                SqlValue::from(email_pattern),
            ],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ContactRecentEmail {
                id: row.text("id")?,
                subject: row.text("subject")?,
                sender_address: row.text("sender_address")?,
                received_at: row.i64("received_at")?,
            })
        })
        .collect()
}

/// Deletes a contact owned by `user_id` (enforces ownership).
pub async fn delete_contact(db: &dyn Database, user_id: &str, contact_id: &str) -> Result<bool> {
    let deleted = db
        .execute(
            "DELETE FROM contacts WHERE id = ? AND user_id = ?",
            &[SqlValue::from(contact_id), SqlValue::from(user_id)],
        )
        .await?;
    Ok(deleted > 0)
}

fn escape_pim_text(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\r', "")
        .replace('\n', "\\n")
        .replace(';', "\\;")
        .replace(',', "\\,")
}

/// Renders contacts as RFC 6350 vCard 4.0 text.
#[must_use]
pub fn render_vcard(contacts: &[Contact]) -> String {
    let mut buf = String::new();
    for c in contacts {
        buf.push_str("BEGIN:VCARD\r\nVERSION:4.0\r\n");
        buf.push_str(&format!("UID:{}\r\n", c.id));
        buf.push_str(&format!("FN:{}\r\n", escape_pim_text(&c.full_name)));
        if let Some(ref email) = c.email {
            buf.push_str(&format!("EMAIL:{}\r\n", escape_pim_text(email)));
        }
        if let Some(ref phone) = c.phone {
            buf.push_str(&format!("TEL:{}\r\n", escape_pim_text(phone)));
        }
        if let Some(ref org) = c.organization {
            buf.push_str(&format!("ORG:{}\r\n", escape_pim_text(org)));
        }
        if let Some(ref notes) = c.notes {
            buf.push_str(&format!("NOTE:{}\r\n", escape_pim_text(notes)));
        }
        buf.push_str("END:VCARD\r\n");
    }
    buf
}

/// Calendar event owned by a single user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEvent {
    /// Event ID.
    pub id: String,
    /// Stable RFC 5545 `UID`.
    pub uid: String,
    /// Event summary/title.
    pub title: String,
    /// Optional description.
    pub description: Option<String>,
    /// Optional location.
    pub location: Option<String>,
    /// Start Unix timestamp (seconds).
    pub starts_at: i64,
    /// End Unix timestamp (seconds).
    pub ends_at: i64,
    /// Whether this is an all-day event.
    pub all_day: bool,
    /// Reminder lead time in minutes, with zero disabling reminders.
    pub reminder_minutes: u8,
}

/// Request payload for creating a calendar event.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CalendarEventInput {
    /// Event summary/title.
    pub title: String,
    /// Optional description.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional location.
    #[serde(default)]
    pub location: Option<String>,
    /// Start Unix timestamp (seconds).
    pub starts_at: i64,
    /// End Unix timestamp (seconds).
    pub ends_at: i64,
    /// All-day flag.
    #[serde(default)]
    pub all_day: bool,
    /// Reminder lead time: none, 5, 10, 30, or 60 minutes.
    #[serde(default)]
    pub reminder_minutes: Option<u8>,
}

impl Validate for CalendarEventInput {
    fn validate(&self) -> Result<()> {
        let mut errors = ValidationErrors::new();
        if self.title.trim().is_empty() {
            errors.add("title", "title is required");
        }
        if self.ends_at < self.starts_at {
            errors.add("ends_at", "ends_at must be >= starts_at");
        }
        if self
            .reminder_minutes
            .is_some_and(|minutes| !matches!(minutes, 0 | 5 | 10 | 30 | 60))
        {
            errors.add("reminder_minutes", "must be none, 5, 10, 30, or 60 minutes");
        }
        finish_validation(errors)
    }
}

/// Creates a calendar event owned by `user_id`.
pub async fn create_calendar_event(
    db: &dyn Database,
    user_id: &str,
    input: &CalendarEventInput,
    now_unix: i64,
) -> Result<CalendarEvent> {
    input.validate()?;
    let id = generate_opaque_token("evt")?;
    let uid = format!("{id}@wasi-mailer.local");

    db.execute(
        "INSERT INTO calendar_events
            (id, user_id, uid, title, description, location, starts_at, ends_at, all_day,
             reminder_minutes, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(uid.as_str()),
            SqlValue::from(input.title.trim()),
            SqlValue::from(input.description.clone()),
            SqlValue::from(input.location.clone()),
            SqlValue::from(input.starts_at),
            SqlValue::from(input.ends_at),
            SqlValue::from(input.all_day),
            SqlValue::from(i64::from(input.reminder_minutes.unwrap_or(0))),
            SqlValue::from(now_unix),
            SqlValue::from(now_unix),
        ],
    )
    .await?;

    Ok(CalendarEvent {
        id,
        uid,
        title: input.title.trim().to_owned(),
        description: input.description.clone(),
        location: input.location.clone(),
        starts_at: input.starts_at,
        ends_at: input.ends_at,
        all_day: input.all_day,
        reminder_minutes: input.reminder_minutes.unwrap_or(0),
    })
}

/// Lists calendar events owned by `user_id`, optionally filtered by `[from, to]`.
pub async fn list_calendar_events(
    db: &dyn Database,
    user_id: &str,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<Vec<CalendarEvent>> {
    let mut sql = String::from(
        "SELECT id, uid, title, description, location, starts_at, ends_at, all_day, reminder_minutes
         FROM calendar_events
         WHERE user_id = ?",
    );
    let mut params = vec![SqlValue::from(user_id)];
    if let Some(f) = from {
        sql.push_str(" AND ends_at >= ?");
        params.push(SqlValue::from(f));
    }
    if let Some(t) = to {
        sql.push_str(" AND starts_at <= ?");
        params.push(SqlValue::from(t));
    }
    sql.push_str(" ORDER BY starts_at ASC, id ASC");

    let rows = db.query(&sql, &params).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(CalendarEvent {
            id: r.text("id")?,
            uid: r.text("uid")?,
            title: r.text("title")?,
            description: r.opt_text("description")?,
            location: r.opt_text("location")?,
            starts_at: r.i64("starts_at")?,
            ends_at: r.i64("ends_at")?,
            all_day: r.bool("all_day")?,
            reminder_minutes: u8::try_from(r.i64("reminder_minutes")?).unwrap_or(0),
        });
    }
    Ok(out)
}

/// Deletes a calendar event owned by `user_id`.
pub async fn delete_calendar_event(
    db: &dyn Database,
    user_id: &str,
    event_id: &str,
) -> Result<bool> {
    let deleted = db
        .execute(
            "DELETE FROM calendar_events WHERE id = ? AND user_id = ?",
            &[SqlValue::from(event_id), SqlValue::from(user_id)],
        )
        .await?;
    Ok(deleted > 0)
}

fn format_ical_utc(unix_secs: i64) -> String {
    // Civil date conversion (Howard Hinnant's algorithm) — zero external dependencies, Wasm-safe.
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}{m:02}{d:02}T{hour:02}{minute:02}{second:02}Z")
}

/// Renders calendar events as RFC 5545 iCalendar (`text/calendar`) output.
#[must_use]
pub fn render_icalendar(events: &[CalendarEvent]) -> String {
    let mut buf = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//wasi-mailer//PIM//EN\r\nCALSCALE:GREGORIAN\r\n",
    );
    for ev in events {
        buf.push_str("BEGIN:VEVENT\r\n");
        buf.push_str(&format!("UID:{}\r\n", ev.uid));
        buf.push_str(&format!("DTSTART:{}\r\n", format_ical_utc(ev.starts_at)));
        buf.push_str(&format!("DTEND:{}\r\n", format_ical_utc(ev.ends_at)));
        buf.push_str(&format!("SUMMARY:{}\r\n", escape_pim_text(&ev.title)));
        if let Some(ref desc) = ev.description {
            buf.push_str(&format!("DESCRIPTION:{}\r\n", escape_pim_text(desc)));
        }
        if let Some(ref loc) = ev.location {
            buf.push_str(&format!("LOCATION:{}\r\n", escape_pim_text(loc)));
        }
        buf.push_str("END:VEVENT\r\n");
    }
    buf.push_str("END:VCALENDAR\r\n");
    buf
}
