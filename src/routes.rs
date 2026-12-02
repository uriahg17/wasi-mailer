//! HTTP API and server-rendered HTML route registration for `mail-gol` Milestone A.

use std::collections::BTreeSet;
use std::sync::Arc;

use gol::auth::{
    DEFAULT_SESSION_COOKIE, DEFAULT_SESSION_TTL_SECS, DbSessionStore, SessionStore,
    build_session_cookie, clear_session_cookie, extract_session_token, password,
};
use gol::db::Database;
use gol::error::{GolError, Result, ValidationErrors};
use gol::mail::MailTransport;
use gol::middleware::{OriginCsrfMiddleware, RequestIdMiddleware, SecurityHeadersMiddleware};
use gol::rate_limit::{RateLimiter, enforce_rate_limit};
use gol::realtime::{EventPublisher, RealtimeEvent};
use gol::response::{Binary, Html, IntoResponse, Json, Redirect, Response, append_header};
use gol::storage::ObjectStore;
use gol::{PageRequest, Request, Router};
use http::{StatusCode, header};
use serde::Deserialize;

use crate::access::{MailboxPermission, resolve_mailbox_scope};
use crate::admin::{
    BrandingInput, CreateUserInput, ForwardingInput, GrantAccessInput, create_forwarding_rule,
    create_user_with_mailbox, delete_forwarding_rule, get_domain_branding, grant_mailbox_access,
    list_forwarding_rules, list_users, revoke_mailbox_access, upsert_domain_branding,
};
use crate::audit;
use crate::backup::{BackupDocument, export_backup, import_mbox, restore_backup};
use crate::drive::{delete_drive_file, download_drive_file, list_drive_files, upload_drive_file};
use crate::jmap::{JmapRequest, build_jmap_session, execute_jmap};
use crate::mfa::{
    RegisterPasskeyInput, enroll_totp, issue_passkey_challenge, list_passkeys, register_passkey,
    verify_and_enable_totp, verify_mfa_or_recovery,
};
use crate::outbound::{
    DraftInput, SendInput, delete_draft, save_draft, send_message, update_draft,
};
use crate::pim::{
    CalendarEventInput, ContactInput, create_calendar_event, create_contact, delete_calendar_event,
    delete_contact, list_calendar_events, list_contacts, render_icalendar, render_vcard,
    update_contact,
};
use crate::prefs::{get_prefs, put_prefs};
use crate::repo::{
    MailView, User, find_user_by_id, find_user_for_login, get_attachment, get_message_detail,
    get_message_detail_with_options, is_safe_inline_mime, list_accessible_mailboxes, list_folders,
    list_messages, message_counts, move_message_to_folder, set_message_read, set_message_starred,
};
use crate::search::search_messages_scoped;
use crate::views::{
    ComposePrefill, ShellContext, render_admin_section_page, render_calendar_page,
    render_compose_page, render_contacts_page, render_drive_page, render_inbox_page,
    render_login_page, render_message_page, render_search_page, render_settings_page,
};

const APP_CSS: &str = include_str!("../static/app.css");
const APP_JS: &str = include_str!("../static/app.js");

/// Clock provider for deterministic testing and portable timestamps.
pub trait Clock: Send + Sync {
    /// Returns current Unix timestamp in seconds.
    fn now_unix(&self) -> i64;
}

/// Default wall-clock provider.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        }
        #[cfg(target_arch = "wasm32")]
        {
            // Fallback monotonic epoch for pure WASI without JS; Workers overrides via JsClock.
            1_764_670_500
        }
    }
}

/// Shared application dependencies injected into `mail-gol` route handlers.
pub struct AppState {
    /// Database backend (D1 or SQLite).
    pub db: Arc<dyn Database>,
    /// Object storage backend (R2, local FS, or memory).
    pub store: Arc<dyn ObjectStore>,
    /// Outbound mail transport (memory, Resend, or Workers `send_email`).
    pub mail_transport: Arc<dyn MailTransport>,
    /// Rate limiter for auth and outbound send endpoints.
    pub rate_limiter: Arc<dyn RateLimiter>,
    /// Realtime mailbox event publisher.
    pub events: Arc<dyn EventPublisher>,
    /// Clock for session expiry checks.
    pub clock: Arc<dyn Clock>,
    /// Whether to emit `Secure` on session cookies.
    pub secure_cookies: bool,
    /// SHA-256-derived key used to encrypt application-managed secrets.
    pub secret_key: [u8; 32],
    /// Allowed origins for cookie-authenticated mutations.
    pub allowed_origins: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct LoginPayload {
    email: String,
    password: String,
}

#[derive(Debug, Default, Deserialize)]
struct MessageListQuery {
    folder: Option<String>,
    mailbox_id: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    per_page: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct CreateFolderPayload {
    mailbox_id: String,
    name: String,
    color: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct UpdateFolderPayload {
    name: Option<String>,
    color: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReorderFolderPayload {
    mailbox_id: String,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BulkMessagesPayload {
    ids: Vec<String>,
    action: String,
    folder_slug: Option<String>,
    until: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SnoozePayload {
    until: i64,
}

#[derive(Debug, Default, Deserialize)]
struct MessageNavigationQuery {
    id: Option<String>,
    view: Option<String>,
    mailbox_id: Option<String>,
}

fn folder_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut previous_dash = true;
    for character in name.trim().to_ascii_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
            previous_dash = false;
        } else if !previous_dash {
            slug.push('-');
            previous_dash = true;
        }
    }
    slug.trim_end_matches('-').chars().take(64).collect()
}

fn validation_error(field: &str, message: &str) -> GolError {
    let mut errors = ValidationErrors::new();
    errors.add(field, message);
    GolError::Validation(errors)
}

async fn authenticate(state: &AppState, req: &Request) -> Result<User> {
    let Some(token) = extract_session_token(req, DEFAULT_SESSION_COOKIE) else {
        return Err(GolError::Unauthorized("missing session".to_owned()));
    };
    let sessions = DbSessionStore::new(state.db.as_ref());
    let Some(verified) = sessions.verify(&token, state.clock.now_unix()).await? else {
        return Err(GolError::Unauthorized(
            "invalid or expired session".to_owned(),
        ));
    };
    let Some(user) = find_user_by_id(state.db.as_ref(), &verified.user_id).await? else {
        return Err(GolError::Unauthorized("user not found".to_owned()));
    };
    if user.disabled {
        return Err(GolError::Unauthorized("account disabled".to_owned()));
    }
    let now = state.clock.now_unix();
    state
        .db
        .execute(
            "UPDATE sessions
             SET user_agent = ?, ip = ?, last_seen_at = ?
             WHERE id = ? AND (last_seen_at IS NULL OR last_seen_at <= ?)",
            &[
                gol::db::SqlValue::from(
                    req.header_str(&http::HeaderName::from_static("user-agent")),
                ),
                gol::db::SqlValue::from(request_ip(req)),
                gol::db::SqlValue::from(now),
                gol::db::SqlValue::from(verified.session_id.as_str()),
                gol::db::SqlValue::from(now.saturating_sub(60)),
            ],
        )
        .await?;
    Ok(user)
}

fn request_ip(req: &Request) -> Option<&str> {
    req.header_str(&http::HeaderName::from_static("cf-connecting-ip"))
        .or_else(|| req.header_str(&http::HeaderName::from_static("x-real-ip")))
}

async fn audit_request(
    state: &AppState,
    req: &Request,
    actor: Option<&str>,
    action: &str,
    target: Option<(&str, &str)>,
    meta: serde_json::Value,
) {
    let _ = audit::record(
        state.db.as_ref(),
        actor,
        action,
        target,
        meta,
        request_ip(req),
        state.clock.now_unix(),
    )
    .await;
}

async fn apply_message_action(
    state: &AppState,
    scope: &crate::access::MailboxScope,
    message_id: &str,
    action: &str,
    folder_slug: Option<&str>,
    until: Option<i64>,
) -> Result<()> {
    let mut message = None;
    for mailbox_id in scope.mailbox_ids() {
        if let Some(row) = state
            .db
            .query_one(
                "SELECT m.mailbox_id, m.raw_storage_key, f.system_role
                 FROM messages m JOIN folders f ON f.id = m.folder_id
                 WHERE m.id = ? AND m.mailbox_id = ?",
                &[
                    gol::db::SqlValue::from(message_id),
                    gol::db::SqlValue::from(mailbox_id.as_str()),
                ],
            )
            .await?
        {
            message = Some((
                row.text("mailbox_id")?,
                row.opt_text("raw_storage_key")?,
                row.opt_text("system_role")?,
            ));
            break;
        }
    }
    let Some((mailbox_id, raw_key, system_role)) = message else {
        return Err(GolError::NotFound("message not found".to_owned()));
    };
    match action {
        "read" => {
            state
                .db
                .execute(
                    "UPDATE messages SET is_read = 1 WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "unread" => {
            state
                .db
                .execute(
                    "UPDATE messages SET is_read = 0 WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "star" | "unstar" => {
            state
                .db
                .execute(
                    "UPDATE messages SET is_starred = ? WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(action == "star"),
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "snooze" => {
            let Some(until) = until.filter(|until| *until > state.clock.now_unix()) else {
                return Err(validation_error("until", "must be a future timestamp"));
            };
            state
                .db
                .execute(
                    "UPDATE messages SET snoozed_until = ? WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(until),
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "unsnooze" => {
            state
                .db
                .execute(
                    "UPDATE messages SET snoozed_until = NULL WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "delete_forever" => {
            if !matches!(system_role.as_deref(), Some("trash" | "spam")) {
                return Err(validation_error(
                    "action",
                    "messages can only be permanently deleted from Trash or Spam",
                ));
            }
            let attachments = state
                .db
                .query(
                    "SELECT storage_key FROM attachments WHERE message_id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id.as_str()),
                    ],
                )
                .await?;
            for attachment in attachments {
                state.store.delete(&attachment.text("storage_key")?).await?;
            }
            if let Some(raw_key) = raw_key {
                state.store.delete(&raw_key).await?;
            }
            state
                .db
                .execute(
                    "DELETE FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        "archive" | "trash" | "spam" | "not_spam" | "inbox" | "move" => {
            let target_slug = match action {
                "archive" => "archive",
                "trash" => "trash",
                "spam" => "spam",
                "not_spam" | "inbox" => "inbox",
                "move" => folder_slug
                    .ok_or_else(|| validation_error("folder_slug", "is required for move"))?,
                _ => return Err(validation_error("action", "is not supported")),
            };
            let target = state
                .db
                .query_one(
                    "SELECT id, system_role FROM folders WHERE mailbox_id = ? AND slug = ?",
                    &[
                        gol::db::SqlValue::from(mailbox_id.as_str()),
                        gol::db::SqlValue::from(target_slug),
                    ],
                )
                .await?
                .ok_or_else(|| GolError::NotFound("folder not found".to_owned()))?;
            let target_id = target.text("id")?;
            let is_trash = target.opt_text("system_role")?.as_deref() == Some("trash");
            state
                .db
                .execute(
                    "UPDATE messages SET folder_id = ?, trashed_at = ?, snoozed_until = NULL
                     WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(target_id),
                        gol::db::SqlValue::from(is_trash.then_some(state.clock.now_unix())),
                        gol::db::SqlValue::from(message_id),
                        gol::db::SqlValue::from(mailbox_id),
                    ],
                )
                .await?;
        }
        _ => return Err(validation_error("action", "is not supported")),
    }
    Ok(())
}

fn mail_view_from_slug(slug: Option<&str>) -> MailView {
    match slug.unwrap_or("inbox") {
        "inbox" => MailView::Inbox,
        "starred" => MailView::Starred,
        "snoozed" => MailView::Snoozed,
        "scheduled" => MailView::Scheduled,
        "sent" => MailView::Sent,
        "drafts" => MailView::Drafts,
        "archive" | "archived" => MailView::Archived,
        "spam" => MailView::Spam,
        "trash" => MailView::Trash,
        slug => MailView::Folder(slug.to_owned()),
    }
}

fn mail_view_key(view: &MailView) -> &str {
    match view {
        MailView::Inbox => "inbox",
        MailView::Starred => "starred",
        MailView::Snoozed => "snoozed",
        MailView::Scheduled => "scheduled",
        MailView::Sent => "sent",
        MailView::Drafts => "drafts",
        MailView::Archived => "archived",
        MailView::Spam => "spam",
        MailView::Trash => "trash",
        MailView::Folder(slug) => slug,
    }
}

async fn render_mail_view(
    state: &AppState,
    req: &Request,
    path_view: Option<MailView>,
) -> Response {
    let Ok(user) = authenticate(state, req).await else {
        return Redirect::found("/").into_response();
    };
    let query: MessageListQuery = req.query().unwrap_or_default();
    let view = path_view.unwrap_or_else(|| mail_view_from_slug(query.folder.as_deref()));
    let view_key = mail_view_key(&view);
    let page_num = query.page.unwrap_or(1).max(1);
    let scope =
        match resolve_mailbox_scope(state.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await
        {
            Ok(scope) => scope,
            Err(error) => return error.into_response(),
        };
    let mailboxes = list_accessible_mailboxes(state.db.as_ref(), &user.id)
        .await
        .unwrap_or_default();
    let folders = match list_folders(state.db.as_ref(), &scope).await {
        Ok(folders) => folders,
        Err(error) => return error.into_response(),
    };
    let branding = get_domain_branding(state.db.as_ref(), "dom_demo")
        .await
        .ok();
    let page = match list_messages(
        state.db.as_ref(),
        &scope,
        &view,
        query.mailbox_id.as_deref(),
        PageRequest {
            page: page_num,
            per_page: 50,
        },
        state.clock.now_unix(),
    )
    .await
    {
        Ok(page) => page,
        Err(error) => return error.into_response(),
    };
    let context = ShellContext {
        user: &user,
        mailboxes: &mailboxes,
        folders: &folders,
        active_mailbox_id: query.mailbox_id.as_deref(),
        active_nav: view_key,
        branding: branding.as_ref(),
        shortcuts_enabled: get_prefs(state.db.as_ref(), &user.id)
            .await
            .map(|preferences| preferences.shortcuts_enabled)
            .unwrap_or(true),
    };
    Html(render_inbox_page(
        &context,
        view_key,
        &page.items,
        page.total,
        page_num,
    ))
    .into_response()
}

async fn perform_login(state: &AppState, email: &str, pw: &str) -> Result<(User, String)> {
    let rl_key = format!("login:{}", email.trim().to_ascii_lowercase());
    enforce_rate_limit(
        state.rate_limiter.as_ref(),
        &rl_key,
        10,
        60,
        state.clock.now_unix(),
    )
    .await?;
    let Some(record) = find_user_for_login(state.db.as_ref(), email).await? else {
        return Err(GolError::Unauthorized(
            "invalid email or password".to_owned(),
        ));
    };
    if record.user.disabled {
        return Err(GolError::Unauthorized("account disabled".to_owned()));
    }
    let ok = password::verify_password(pw, &record.password_hash)?;
    if !ok {
        return Err(GolError::Unauthorized(
            "invalid email or password".to_owned(),
        ));
    }
    let sessions = DbSessionStore::new(state.db.as_ref());
    let issued = sessions
        .create(
            &record.user.id,
            state.clock.now_unix(),
            DEFAULT_SESSION_TTL_SECS,
        )
        .await?;
    let cookie = build_session_cookie(
        DEFAULT_SESSION_COOKIE,
        &issued.raw_token,
        DEFAULT_SESSION_TTL_SECS,
        state.secure_cookies,
    );
    Ok((record.user, cookie))
}

/// Builds the complete Milestone A [`Router`] for `mail-gol`.
pub fn build_router(state: Arc<AppState>) -> Result<Router> {
    let router = Router::new()
        .layer(RequestIdMiddleware)
        .layer(SecurityHeadersMiddleware::default())
        .layer(OriginCsrfMiddleware::new(state.allowed_origins.clone()));

    let s = Arc::clone(&state);
    let router = router.get("/health", move |_req| {
        let _ = Arc::clone(&s);
        async { Json(serde_json::json!({ "status": "ok", "service": "mail-gol" })) }
    })?;

    // POST /api/auth/login
    let s = Arc::clone(&state);
    let router = router.post("/api/auth/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            let payload: LoginPayload = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match perform_login(&s, &payload.email, &payload.password).await {
                Ok((user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.success",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let mut resp = Json(serde_json::json!({ "user": user })).into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Err(e) => {
                    audit_request(
                        &s,
                        &req,
                        None,
                        "auth.login.failure",
                        None,
                        serde_json::json!({ "email": payload.email }),
                    )
                    .await;
                    e.into_response()
                }
            }
        }
    })?;

    // POST /api/auth/logout
    let s = Arc::clone(&state);
    let router = router.post("/api/auth/logout", move |req| {
        let s = Arc::clone(&s);
        async move {
            audit_request(&s, &req, None, "auth.logout", None, serde_json::json!({})).await;
            if let Some(token) = extract_session_token(&req, DEFAULT_SESSION_COOKIE) {
                let sessions = DbSessionStore::new(s.db.as_ref());
                let _ = sessions.revoke_by_token(&token).await;
            }
            let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
            let cleared = clear_session_cookie(DEFAULT_SESSION_COOKIE, s.secure_cookies);
            append_header(&mut resp, header::SET_COOKIE, &cleared);
            resp
        }
    })?;

    // GET/PUT /api/settings/preferences
    let s = Arc::clone(&state);
    let router = router.get("/api/settings/preferences", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match get_prefs(s.db.as_ref(), &user.id).await {
                Ok(preferences) => Json(preferences).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/settings/preferences", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let patch: serde_json::Value = match req.json() {
                Ok(patch) => patch,
                Err(error) => return error.into_response(),
            };
            match put_prefs(s.db.as_ref(), &user.id, patch, s.clock.now_unix()).await {
                Ok(preferences) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.preferences.update",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(preferences).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    // GET /api/auth/me
    let s = Arc::clone(&state);
    let router = router.get("/api/auth/me", move |req| {
        let s = Arc::clone(&s);
        async move {
            match authenticate(&s, &req).await {
                Ok(user) => Json(serde_json::json!({ "user": user })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/folders
    let s = Arc::clone(&state);
    let router = router.get("/api/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match list_folders(s.db.as_ref(), &scope).await {
                Ok(folders) => Json(serde_json::json!({ "folders": folders })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/folders
    let s = Arc::clone(&state);
    let router = router.post("/api/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: CreateFolderPayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::FullAccess,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return GolError::NotFound("mailbox not found".to_owned()).into_response();
            }
            let name = input.name.trim();
            let slug = folder_slug(name);
            if name.is_empty() || name.len() > 64 || slug.is_empty() {
                return validation_error("name", "must contain 1 to 64 characters")
                    .into_response();
            }
            if [
                "inbox", "sent", "drafts", "scheduled", "archive", "spam", "trash",
            ]
            .contains(&slug.as_str())
            {
                return validation_error("name", "name is reserved for a system folder")
                    .into_response();
            }
            if let Some(color) = input.color.as_deref()
                && !(color.len() == 7
                    && color.starts_with('#')
                    && color[1..].chars().all(|character| character.is_ascii_hexdigit()))
            {
                return validation_error("color", "must be a six-digit hex color").into_response();
            }
            let duplicate = match s
                .db
                .query_one(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND slug = ?",
                    &[
                        gol::db::SqlValue::from(input.mailbox_id.as_str()),
                        gol::db::SqlValue::from(slug.as_str()),
                    ],
                )
                .await
            {
                Ok(duplicate) => duplicate.is_some(),
                Err(error) => return error.into_response(),
            };
            if duplicate {
                return validation_error("name", "a folder with that name already exists")
                    .into_response();
            }
            let next_order = match s
                .db
                .query_one(
                    "SELECT COALESCE(MAX(sort_order), 100) + 1 AS next_order
                     FROM folders WHERE mailbox_id = ? AND system_role IS NULL",
                    &[gol::db::SqlValue::from(input.mailbox_id.as_str())],
                )
                .await
            {
                Ok(row) => row
                    .and_then(|row| row.i64("next_order").ok())
                    .unwrap_or(101),
                Err(error) => return error.into_response(),
            };
            let id = match password::generate_opaque_token("fld") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            if let Err(error) = s
                .db
                .execute(
                    "INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order, color)
                     VALUES (?, ?, ?, ?, NULL, ?, ?)",
                    &[
                        gol::db::SqlValue::from(id.as_str()),
                        gol::db::SqlValue::from(input.mailbox_id.as_str()),
                        gol::db::SqlValue::from(slug.as_str()),
                        gol::db::SqlValue::from(name),
                        gol::db::SqlValue::from(next_order),
                        gol::db::SqlValue::from(input.color.as_deref()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            Json(serde_json::json!({
                "id": id,
                "mailbox_id": input.mailbox_id,
                "slug": slug,
                "name": name,
                "color": input.color,
                "system_role": null,
                "sort_order": next_order
            }))
            .into_response()
        }
    })?;

    // PUT /api/folders/:id
    let s = Arc::clone(&state);
    let router = router.put("/api/folders/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let folder_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: UpdateFolderPayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::FullAccess,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let mut current = None;
            for mailbox_id in scope.mailbox_ids() {
                match s
                    .db
                    .query_one(
                        "SELECT mailbox_id, slug, name, system_role, color FROM folders
                         WHERE id = ? AND mailbox_id = ?",
                        &[
                            gol::db::SqlValue::from(folder_id.as_str()),
                            gol::db::SqlValue::from(mailbox_id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(Some(row)) => {
                        current = Some((
                            row.text("mailbox_id").unwrap_or_default(),
                            row.text("slug").unwrap_or_default(),
                            row.text("name").unwrap_or_default(),
                            row.opt_text("system_role").unwrap_or_default(),
                            row.opt_text("color").unwrap_or_default(),
                        ));
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
            }
            let Some((mailbox_id, old_slug, old_name, system_role, old_color)) = current else {
                return GolError::NotFound("folder not found".to_owned()).into_response();
            };
            if system_role.is_some() {
                return validation_error("folder", "system folders cannot be changed")
                    .into_response();
            }
            let name = input.name.as_deref().unwrap_or(&old_name).trim();
            let slug = folder_slug(name);
            if name.is_empty() || name.len() > 64 || slug.is_empty() {
                return validation_error("name", "must contain 1 to 64 characters")
                    .into_response();
            }
            if let Some(color) = input.color.as_deref()
                && !(color.len() == 7
                    && color.starts_with('#')
                    && color[1..].chars().all(|character| character.is_ascii_hexdigit()))
            {
                return validation_error("color", "must be a six-digit hex color").into_response();
            }
            if slug != old_slug {
                let duplicate = match s
                    .db
                    .query_one(
                        "SELECT id FROM folders WHERE mailbox_id = ? AND slug = ? AND id <> ?",
                        &[
                            gol::db::SqlValue::from(mailbox_id.as_str()),
                            gol::db::SqlValue::from(slug.as_str()),
                            gol::db::SqlValue::from(folder_id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(row) => row.is_some(),
                    Err(error) => return error.into_response(),
                };
                if duplicate {
                    return validation_error("name", "a folder with that name already exists")
                        .into_response();
                }
            }
            let color = input.color.as_deref().or(old_color.as_deref());
            match s
                .db
                .execute(
                    "UPDATE folders SET slug = ?, name = ?, color = ? WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(slug.as_str()),
                        gol::db::SqlValue::from(name),
                        gol::db::SqlValue::from(color),
                        gol::db::SqlValue::from(folder_id.as_str()),
                        gol::db::SqlValue::from(mailbox_id.as_str()),
                    ],
                )
                .await
            {
                Ok(_) => Json(serde_json::json!({
                    "id": folder_id,
                    "mailbox_id": mailbox_id,
                    "slug": slug,
                    "name": name,
                    "color": color
                }))
                .into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // DELETE /api/folders/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/folders/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let folder_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::FullAccess,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let mut folder = None;
            for mailbox_id in scope.mailbox_ids() {
                match s
                    .db
                    .query_one(
                        "SELECT mailbox_id, system_role FROM folders WHERE id = ? AND mailbox_id = ?",
                        &[
                            gol::db::SqlValue::from(folder_id.as_str()),
                            gol::db::SqlValue::from(mailbox_id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(Some(row)) => {
                        folder = Some((
                            row.text("mailbox_id").unwrap_or_default(),
                            row.opt_text("system_role").unwrap_or_default(),
                        ));
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
            }
            let Some((mailbox_id, system_role)) = folder else {
                return GolError::NotFound("folder not found".to_owned()).into_response();
            };
            if system_role.is_some() {
                return validation_error("folder", "system folders cannot be deleted")
                    .into_response();
            }
            let inbox = match s
                .db
                .query_one(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND system_role = 'inbox'",
                    &[gol::db::SqlValue::from(mailbox_id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row.text("id").unwrap_or_default(),
                Ok(None) => {
                    return GolError::Internal("inbox folder missing".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            if let Err(error) = s
                .db
                .execute(
                    "UPDATE messages SET folder_id = ? WHERE folder_id = ?",
                    &[
                        gol::db::SqlValue::from(inbox.as_str()),
                        gol::db::SqlValue::from(folder_id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            match s
                .db
                .execute(
                    "DELETE FROM folders WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(folder_id.as_str()),
                        gol::db::SqlValue::from(mailbox_id.as_str()),
                    ],
                )
                .await
            {
                Ok(_) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // POST /api/folders/reorder
    let s = Arc::clone(&state);
    let router = router.post("/api/folders/reorder", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: ReorderFolderPayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::FullAccess,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return GolError::NotFound("mailbox not found".to_owned()).into_response();
            }
            let rows = match s
                .db
                .query(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND system_role IS NULL",
                    &[gol::db::SqlValue::from(input.mailbox_id.as_str())],
                )
                .await
            {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let existing: BTreeSet<String> = rows
                .into_iter()
                .filter_map(|row| row.text("id").ok())
                .collect();
            let requested: BTreeSet<String> = input.ids.iter().cloned().collect();
            if requested.len() != input.ids.len() || requested != existing {
                return validation_error("ids", "must contain every custom folder exactly once")
                    .into_response();
            }
            for (index, id) in input.ids.iter().enumerate() {
                let order = i64::try_from(index).unwrap_or(i64::MAX).saturating_add(100);
                if let Err(error) = s
                    .db
                    .execute(
                        "UPDATE folders SET sort_order = ? WHERE id = ? AND mailbox_id = ? AND system_role IS NULL",
                        &[
                            gol::db::SqlValue::from(order),
                            gol::db::SqlValue::from(id.as_str()),
                            gol::db::SqlValue::from(input.mailbox_id.as_str()),
                        ],
                    )
                    .await
                {
                    return error.into_response();
                }
            }
            Json(serde_json::json!({ "ok": true })).into_response()
        }
    })?;

    // POST /api/messages/bulk
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/bulk", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: BulkMessagesPayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if input.ids.is_empty() || input.ids.len() > 500 {
                return validation_error("ids", "must contain between 1 and 500 messages")
                    .into_response();
            }
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            for id in &input.ids {
                if let Err(error) = apply_message_action(
                    &s,
                    &scope,
                    id,
                    &input.action,
                    input.folder_slug.as_deref(),
                    input.until,
                )
                .await
                {
                    return error.into_response();
                }
            }
            Json(serde_json::json!({ "updated": input.ids.len() })).into_response()
        }
    })?;

    // POST /api/messages/empty
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/empty", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct EmptyPayload {
                view: String,
                mailbox_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: EmptyPayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !matches!(input.view.as_str(), "trash" | "spam") {
                return validation_error("view", "must be trash or spam").into_response();
            }
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            let mailbox_ids: Vec<&str> = match input.mailbox_id.as_deref() {
                Some(mailbox_id) if scope.contains(mailbox_id) => vec![mailbox_id],
                Some(_) => {
                    return GolError::NotFound("mailbox not found".to_owned()).into_response();
                }
                None => scope.mailbox_ids().iter().map(String::as_str).collect(),
            };
            let mut ids = Vec::new();
            for mailbox_id in mailbox_ids {
                match s
                    .db
                    .query(
                        "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id
                         WHERE m.mailbox_id = ? AND f.system_role = ?",
                        &[
                            gol::db::SqlValue::from(mailbox_id),
                            gol::db::SqlValue::from(input.view.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(rows) => ids.extend(rows.into_iter().filter_map(|row| row.text("id").ok())),
                    Err(error) => return error.into_response(),
                }
            }
            let count = ids.len();
            for id in ids {
                if let Err(error) =
                    apply_message_action(&s, &scope, &id, "delete_forever", None, None).await
                {
                    return error.into_response();
                }
            }
            Json(serde_json::json!({ "deleted": count })).into_response()
        }
    })?;

    // POST and DELETE /api/messages/:id/snooze
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/snooze", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let payload: SnoozePayload = match req.json() {
                Ok(payload) => payload,
                Err(error) => return error.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            match apply_message_action(&s, &scope, &id, "snooze", None, Some(payload.until)).await {
                Ok(()) => {
                    Json(serde_json::json!({ "snoozed_until": payload.until })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/messages/:id/snooze", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            match apply_message_action(&s, &scope, &id, "unsnooze", None, None).await {
                Ok(()) => Json(serde_json::json!({ "unsnoozed": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // GET /api/messages/counts
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/counts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: MessageListQuery = req.query().unwrap_or_default();
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            match message_counts(
                s.db.as_ref(),
                &scope,
                query.mailbox_id.as_deref(),
                s.clock.now_unix(),
            )
            .await
            {
                Ok(counts) => Json(counts).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // GET /api/messages
    let s = Arc::clone(&state);
    let router = router.get("/api/messages", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let q: MessageListQuery = req.query().unwrap_or_default();
            let page_req = PageRequest {
                page: q.page.unwrap_or(1),
                per_page: q.per_page.unwrap_or(50),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let view = mail_view_from_slug(q.folder.as_deref());
            let page = list_messages(
                s.db.as_ref(),
                &scope,
                &view,
                q.mailbox_id.as_deref(),
                page_req,
                s.clock.now_unix(),
            )
            .await;
            match page {
                Ok(page) => Json(page).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /static/app.css (content-hashed ?v= in HTML; no-cache prevents stale styles)
    let router = router.get("/static/app.css", |_req| async {
        let mut resp = Binary {
            content_type: "text/css; charset=utf-8".to_owned(),
            body: bytes::Bytes::from_static(APP_CSS.as_bytes()),
            content_disposition: None,
        }
        .into_response();
        append_header(&mut resp, header::CACHE_CONTROL, "no-cache");
        resp
    })?;

    // GET /static/app.js (content-hashed ?v= in HTML; no-cache prevents stale runtime)
    let router = router.get("/static/app.js", |_req| async {
        let mut resp = Binary {
            content_type: "application/javascript; charset=utf-8".to_owned(),
            body: bytes::Bytes::from_static(APP_JS.as_bytes()),
            content_disposition: None,
        }
        .into_response();
        append_header(&mut resp, header::CACHE_CONTROL, "no-cache");
        resp
    })?;

    // POST /api/admin/domains/:id/logo (direct logo image upload to ObjectStore)
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/domains/:id/logo", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            if user.role != crate::access::UserRole::Admin {
                return GolError::Forbidden("admin role required".to_owned()).into_response();
            }
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let content_type = req
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                content_type.as_str(),
                "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif"
            ) {
                return GolError::BadRequest("logo must be PNG, JPEG, WebP, or GIF".to_owned())
                    .into_response();
            }
            let data = req.body().clone();
            if data.is_empty() || data.len() > 2 * 1024 * 1024 {
                return GolError::BadRequest("logo must be between 1 B and 2 MB".to_owned())
                    .into_response();
            }
            let key = format!("branding/{domain_id}/logo");
            if let Err(e) = s.store.put(&key, data, Some(&content_type)).await {
                return e.into_response();
            }
            let now = s.clock.now_unix();
            let logo_url = format!("/api/domains/{domain_id}/logo?v={now}");
            let existing = get_domain_branding(s.db.as_ref(), &domain_id).await.ok();
            let input = BrandingInput {
                app_name: existing
                    .as_ref()
                    .map(|b| b.app_name.clone())
                    .unwrap_or_else(|| "mail-gol".to_owned()),
                accent_color: existing
                    .as_ref()
                    .map(|b| b.accent_color.clone())
                    .unwrap_or_else(|| "#0F766E".to_owned()),
                logo_url: Some(logo_url.clone()),
            };
            match upsert_domain_branding(s.db.as_ref(), &user, &domain_id, &input, now).await {
                Ok(b) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "branding.logo.upload",
                        Some(("domain", &domain_id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(b).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/domains/:id/logo (serves uploaded branding logo)
    let s = Arc::clone(&state);
    let router = router.get("/api/domains/:id/logo", move |req| {
        let s = Arc::clone(&s);
        async move {
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let key = format!("branding/{domain_id}/logo");
            match s.store.get(&key).await {
                Ok(Some(obj)) => {
                    let mut resp = Binary {
                        content_type: obj
                            .meta
                            .content_type
                            .unwrap_or_else(|| "image/png".to_owned()),
                        body: obj.bytes,
                        content_disposition: None,
                    }
                    .into_response();
                    append_header(&mut resp, header::CACHE_CONTROL, "public, max-age=3600");
                    resp
                }
                Ok(None) => GolError::NotFound("logo not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/mailboxes (Account Switcher & Cmd+K Command Palette)
    let s = Arc::clone(&state);
    let router = router.get("/api/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_accessible_mailboxes(s.db.as_ref(), &user.id).await {
                Ok(mailboxes) => {
                    Json(serde_json::json!({ "mailboxes": mailboxes })).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/messages/navigation?id=&view=&mailbox_id=
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/navigation", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: MessageNavigationQuery = req.query().unwrap_or_default();
            let Some(id) = query.id.as_deref() else {
                return validation_error("id", "is required").into_response();
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::ReadOnly,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let view = mail_view_from_slug(query.view.as_deref());
            let page = match list_messages(
                s.db.as_ref(),
                &scope,
                &view,
                query.mailbox_id.as_deref(),
                PageRequest {
                    page: 1,
                    per_page: 500,
                },
                s.clock.now_unix(),
            )
            .await
            {
                Ok(page) => page,
                Err(error) => return error.into_response(),
            };
            let Some(index) = page.items.iter().position(|message| message.id == id) else {
                return GolError::NotFound("message not found in this view".to_owned())
                    .into_response();
            };
            Json(serde_json::json!({
                "prev_id": index.checked_sub(1).and_then(|i| page.items.get(i)).map(|m| m.id.as_str()),
                "previous_id": index.checked_sub(1).and_then(|i| page.items.get(i)).map(|m| m.id.as_str()),
                "next_id": page.items.get(index + 1).map(|m| m.id.as_str()),
                "position": index + 1,
                "total": page.items.len()
            }))
            .into_response()
        }
    })?;

    // GET /api/messages/:id?images=1
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct DetailQuery {
                images: Option<u8>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let allow_images = req.query::<DetailQuery>().unwrap_or_default().images == Some(1);
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match get_message_detail_with_options(s.db.as_ref(), &scope, &msg_id, allow_images)
                .await
            {
                Ok(Some(detail)) => Json(detail).into_response(),
                Ok(None) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/messages/:id/original
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id/original", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::ReadOnly,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let Some(detail) = (match get_message_detail(s.db.as_ref(), &scope, &id).await {
                Ok(detail) => detail,
                Err(error) => return error.into_response(),
            }) else {
                return GolError::NotFound("message not found".to_owned()).into_response();
            };
            let raw_key = match s
                .db
                .query_one(
                    "SELECT raw_storage_key FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(id.as_str()),
                        gol::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
                    ],
                )
                .await
            {
                Ok(row) => match row {
                    Some(row) => match row.opt_text("raw_storage_key") {
                        Ok(key) => key,
                        Err(error) => return error.into_response(),
                    },
                    None => None,
                },
                Err(error) => return error.into_response(),
            };
            let raw = if let Some(key) = raw_key {
                match s.store.get(&key).await {
                    Ok(Some(object)) => object.bytes,
                    Ok(None) => {
                        return GolError::NotFound("original message not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                }
            } else {
                let safe = |value: &str| value.replace(['\r', '\n'], " ");
                let from = if detail.summary.sender_name.trim().is_empty() {
                    detail.summary.sender_address.clone()
                } else {
                    format!(
                        "{} <{}>",
                        safe(&detail.summary.sender_name),
                        safe(&detail.summary.sender_address)
                    )
                };
                bytes::Bytes::from(format!(
                    "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}",
                    safe(&from),
                    safe(&detail.recipient_addresses),
                    safe(&detail.summary.subject),
                    detail.summary.received_at,
                    detail.body_text
                ))
            };
            Binary {
                content_type: "text/plain; charset=utf-8".to_owned(),
                body: raw,
                content_disposition: Some("inline; filename=\"message.eml\"".to_owned()),
            }
            .into_response()
        }
    })?;

    // GET /api/messages/:id/authentication
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id/authentication", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            let detail = match get_message_detail(s.db.as_ref(), &scope, &id).await {
                Ok(Some(detail)) => detail,
                Ok(None) => {
                    return GolError::NotFound("message not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let result = match s
                .db
                .query_one(
                    "SELECT auth_results FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[
                        gol::db::SqlValue::from(id.as_str()),
                        gol::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
                    ],
                )
                .await
            {
                Ok(Some(row)) => {
                    let Some(json) = (match row.opt_text("auth_results") {
                        Ok(json) => json,
                        Err(error) => return error.into_response(),
                    }) else {
                        return Json(serde_json::json!({
                            "spf": "none", "dkim": "none", "dmarc": "none"
                        }))
                        .into_response();
                    };
                    match serde_json::from_str::<serde_json::Value>(&json) {
                        Ok(result) => result,
                        Err(error) => {
                            return GolError::Internal(format!(
                                "invalid authentication results: {error}"
                            ))
                            .into_response();
                        }
                    }
                }
                Ok(None) => {
                    return GolError::NotFound("message not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            Json(result).into_response()
        }
    })?;

    // GET /api/messages/:id/thread
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id/thread", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            let Some(detail) = (match get_message_detail(s.db.as_ref(), &scope, &id).await {
                Ok(detail) => detail,
                Err(error) => return error.into_response(),
            }) else {
                return GolError::NotFound("message not found".to_owned()).into_response();
            };
            let rows = match s
                .db
                .query(
                    "SELECT id FROM messages WHERE mailbox_id = ? AND thread_id = ?
                     ORDER BY received_at ASC",
                    &[
                        gol::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
                        gol::db::SqlValue::from(detail.summary.thread_id.as_str()),
                    ],
                )
                .await
            {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let mut messages = Vec::new();
            for row in rows {
                let thread_message_id = match row.text("id") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                match get_message_detail(s.db.as_ref(), &scope, &thread_message_id).await {
                    Ok(Some(detail)) => messages.push(detail),
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
            }
            Json(serde_json::json!({ "messages": messages })).into_response()
        }
    })?;

    // POST /api/messages/:id/read
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/read", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ReadPayload {
                is_read: bool,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let payload: ReadPayload = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match set_message_read(s.db.as_ref(), &scope, &msg_id, payload.is_read).await {
                Ok(true) => Json(serde_json::json!({ "updated": true })).into_response(),
                Ok(false) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/messages/:id/star
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/star", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct StarPayload {
                is_starred: bool,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let payload: StarPayload = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match set_message_starred(s.db.as_ref(), &scope, &msg_id, payload.is_starred).await {
                Ok(true) => Json(serde_json::json!({ "updated": true })).into_response(),
                Ok(false) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/messages/:id/move
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/move", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MovePayload {
                folder: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let payload: MovePayload = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match move_message_to_folder(s.db.as_ref(), &scope, &msg_id, &payload.folder).await {
                Ok(true) => Json(serde_json::json!({ "moved": true })).into_response(),
                Ok(false) => GolError::NotFound("message or target folder not found".to_owned())
                    .into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/attachments/:id?disposition=inline|attachment
    let s = Arc::clone(&state);
    let router = router.get("/api/attachments/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct DispQuery {
                disposition: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let att_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let want_inline = req
                .query::<DispQuery>()
                .unwrap_or_default()
                .disposition
                .as_deref()
                == Some("inline");
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let Some(record) = (match get_attachment(s.db.as_ref(), &scope, &att_id).await {
                Ok(r) => r,
                Err(e) => return e.into_response(),
            }) else {
                return GolError::NotFound("attachment not found".to_owned()).into_response();
            };
            match s.store.get(&record.storage_key).await {
                Ok(Some(data)) => {
                    let safe_name = record.meta.filename.replace(['"', '\r', '\n', '\\'], "_");
                    let disp_kind = if want_inline && is_safe_inline_mime(&record.meta.content_type)
                    {
                        "inline"
                    } else {
                        "attachment"
                    };
                    Binary {
                        content_type: record.meta.content_type,
                        body: data.bytes,
                        content_disposition: Some(format!("{disp_kind}; filename=\"{safe_name}\"")),
                    }
                    .into_response()
                }
                Ok(None) => {
                    GolError::NotFound("attachment object missing".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // HTML Shell: GET /
    let s = Arc::clone(&state);
    let router = router.get("/", move |req| {
        let s = Arc::clone(&s);
        async move {
            if authenticate(&s, &req).await.is_ok() {
                Redirect::found("/inbox").into_response()
            } else {
                let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
                Html(render_login_page(None, branding.as_ref())).into_response()
            }
        }
    })?;

    // HTML Shell: POST /login
    let s = Arc::clone(&state);
    let router = router.post("/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let payload: LoginPayload = match req.form() {
                Ok(p) => p,
                Err(_) => {
                    let mut resp: Response = Html(render_login_page(
                        Some("Invalid login form"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *resp.status_mut() = StatusCode::BAD_REQUEST;
                    return resp;
                }
            };
            match perform_login(&s, &payload.email, &payload.password).await {
                Ok((user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.success",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let mut resp = Redirect::see_other("/inbox").into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Err(_) => {
                    audit_request(
                        &s,
                        &req,
                        None,
                        "auth.login.failure",
                        None,
                        serde_json::json!({ "email": payload.email }),
                    )
                    .await;
                    let mut resp: Response = Html(render_login_page(
                        Some("Invalid email or password"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *resp.status_mut() = StatusCode::UNAUTHORIZED;
                    resp
                }
            }
        }
    })?;

    // HTML Shell: POST /logout
    let s = Arc::clone(&state);
    let router = router.post("/logout", move |req| {
        let s = Arc::clone(&s);
        async move {
            audit_request(&s, &req, None, "auth.logout", None, serde_json::json!({})).await;
            if let Some(token) = extract_session_token(&req, DEFAULT_SESSION_COOKIE) {
                let sessions = DbSessionStore::new(s.db.as_ref());
                let _ = sessions.revoke_by_token(&token).await;
            }
            let mut resp = Redirect::see_other("/").into_response();
            let cleared = clear_session_cookie(DEFAULT_SESSION_COOKIE, s.secure_cookies);
            append_header(&mut resp, header::SET_COOKIE, &cleared);
            resp
        }
    })?;

    // HTML Shell: GET /inbox
    let s = Arc::clone(&state);
    let router = router.get("/inbox", move |req| {
        let s = Arc::clone(&s);
        async move { render_mail_view(&s, &req, None).await }
    })?;
    let mut router = router;
    for (path, view) in [
        ("/starred", MailView::Starred),
        ("/snoozed", MailView::Snoozed),
        ("/scheduled", MailView::Scheduled),
        ("/sent", MailView::Sent),
        ("/drafts", MailView::Drafts),
        ("/archived", MailView::Archived),
        ("/archive", MailView::Archived),
        ("/spam", MailView::Spam),
        ("/trash", MailView::Trash),
    ] {
        let s = Arc::clone(&state);
        router = router.get(path, move |req| {
            let s = Arc::clone(&s);
            let view = view.clone();
            async move { render_mail_view(&s, &req, Some(view)).await }
        })?;
    }
    let s = Arc::clone(&state);
    router = router.get("/folders/:slug", move |req| {
        let s = Arc::clone(&s);
        async move {
            let slug = match req.path_params().require("slug") {
                Ok(slug) => slug.to_owned(),
                Err(error) => return error.into_response(),
            };
            render_mail_view(&s, &req, Some(MailView::Folder(slug))).await
        }
    })?;

    // HTML Shell: GET /messages/:id?images=1
    let s = Arc::clone(&state);
    let router = router.get("/messages/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct MsgQ {
                images: Option<u8>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let allow_images = req.query::<MsgQ>().unwrap_or_default().images == Some(1);
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = match list_folders(s.db.as_ref(), &scope).await {
                Ok(f) => f,
                Err(e) => return e.into_response(),
            };
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            match get_message_detail_with_options(s.db.as_ref(), &scope, &msg_id, allow_images)
                .await
            {
                Ok(Some(detail)) => {
                    let ctx = ShellContext {
                        user: &user,
                        mailboxes: &mailboxes,
                        folders: &folders,
                        active_mailbox_id: Some(&detail.summary.mailbox_id),
                        active_nav: &detail.summary.folder_slug,
                        branding: branding.as_ref(),
                        shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                            .await
                            .map(|preferences| preferences.shortcuts_enabled)
                            .unwrap_or(true),
                    };
                    Html(render_message_page(&ctx, &detail, allow_images)).into_response()
                }
                Ok(None) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/drafts
    let s = Arc::clone(&state);
    let router = router.post("/api/drafts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let input: DraftInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            match save_draft(s.db.as_ref(), &send_scope, &input, s.clock.now_unix()).await {
                Ok(res) => {
                    let mut resp = Json(res).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // PUT /api/drafts/:id
    let s = Arc::clone(&state);
    let router = router.put("/api/drafts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let draft_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let input: DraftInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            match update_draft(
                s.db.as_ref(),
                &send_scope,
                &draft_id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(res) => Json(res).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // DELETE /api/drafts/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/drafts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let draft_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            match delete_draft(s.db.as_ref(), &send_scope, &draft_id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => GolError::NotFound("draft not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/messages/send
    let s = Arc::clone(&state);
    let router = router.post("/api/messages/send", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let rl_key = format!("send:{}", user.id);
            if let Err(e) =
                enforce_rate_limit(s.rate_limiter.as_ref(), &rl_key, 20, 60, s.clock.now_unix())
                    .await
            {
                return e.into_response();
            }
            let input: SendInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            let now = s.clock.now_unix();
            match send_message(
                s.db.as_ref(),
                s.store.as_ref(),
                s.mail_transport.as_ref(),
                &send_scope,
                &input,
                now,
            )
            .await
            {
                Ok(res) => {
                    let _ = s
                        .events
                        .publish(RealtimeEvent {
                            topic: format!("mailbox:{}", input.mailbox_id),
                            event_type: "message.sent".to_owned(),
                            payload: serde_json::json!({
                                "id": res.id,
                                "thread_id": res.thread_id,
                                "mailbox_id": input.mailbox_id,
                            }),
                            timestamp: now,
                        })
                        .await;
                    let mut resp = Json(res).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/search?q=...&mailbox_id=...&page=1&per_page=25
    let s = Arc::clone(&state);
    let router = router.get("/api/search", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Default, Deserialize)]
            struct SearchQuery {
                #[serde(default)]
                q: String,
                mailbox_id: Option<String>,
                page: Option<u32>,
                per_page: Option<u32>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let sq: SearchQuery = req.query().unwrap_or_default();
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let page_req = PageRequest {
                page: sq.page.unwrap_or(1).max(1),
                per_page: sq.per_page.unwrap_or(25).clamp(1, 100),
            };
            match search_messages_scoped(
                s.db.as_ref(),
                &scope,
                sq.mailbox_id.as_deref(),
                &sq.q,
                page_req,
            )
            .await
            {
                Ok(page) => Json(page).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/events?since=<unix>
    let s = Arc::clone(&state);
    let router = router.get("/api/events", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Default, Deserialize)]
            struct EventsQuery {
                #[serde(default)]
                since: i64,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let eq: EventsQuery = req.query().unwrap_or_default();
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let topics: Vec<String> = scope
                .mailbox_ids()
                .iter()
                .map(|id| format!("mailbox:{id}"))
                .collect();
            match s.events.recent_for_topics(&topics, eq.since).await {
                Ok(events) => Json(serde_json::json!({ "events": events })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // HTML Shell: GET /compose
    let s = Arc::clone(&state);
    let router = router.get("/compose", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct ComposeQ {
                mailbox_id: Option<String>,
                to: Option<String>,
                reply_to: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let cq: ComposeQ = req.query().unwrap_or_default();
            let read_scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let sendable: Vec<_> = mailboxes
                .iter()
                .filter(|m| send_scope.contains(&m.id))
                .cloned()
                .collect();
            let folders = list_folders(s.db.as_ref(), &read_scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();

            let mut prefill = ComposePrefill {
                mailbox_id: cq
                    .mailbox_id
                    .clone()
                    .filter(|id| send_scope.contains(id))
                    .or_else(|| sendable.first().map(|m| m.id.clone()))
                    .unwrap_or_default(),
                to: cq.to.unwrap_or_default(),
                ..ComposePrefill::default()
            };
            if let Some(reply_id) = cq.reply_to
                && let Ok(Some(orig)) =
                    get_message_detail_with_options(s.db.as_ref(), &read_scope, &reply_id, false)
                        .await
            {
                prefill.to = orig.summary.sender_address;
                prefill.subject = if orig.summary.subject.to_ascii_lowercase().starts_with("re:") {
                    orig.summary.subject
                } else {
                    format!("Re: {}", orig.summary.subject)
                };
                if send_scope.contains(&orig.summary.mailbox_id) {
                    prefill.mailbox_id = orig.summary.mailbox_id;
                }
            }
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: Some(&prefill.mailbox_id),
                active_nav: "compose",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_compose_page(&ctx, &sendable, &prefill, None)).into_response()
        }
    })?;

    // HTML Shell: POST /compose
    let s = Arc::clone(&state);
    let router = router.post("/compose", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ComposeForm {
                mailbox_id: String,
                to: String,
                #[serde(default)]
                cc: String,
                #[serde(default)]
                bcc: String,
                subject: String,
                body_text: String,
                #[serde(default)]
                in_reply_to: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let form: ComposeForm = match req.form() {
                Ok(f) => f,
                Err(_) => {
                    return GolError::BadRequest("invalid compose form".to_owned()).into_response();
                }
            };
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            let split_csv = |raw: &str| -> Vec<String> {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            };
            let input = SendInput {
                mailbox_id: form.mailbox_id.clone(),
                to: split_csv(&form.to),
                cc: split_csv(&form.cc),
                bcc: split_csv(&form.bcc),
                subject: form.subject.clone(),
                body_text: form.body_text.clone(),
                body_html: None,
                in_reply_to: form.in_reply_to.clone().filter(|s| !s.trim().is_empty()),
                references: None,
                draft_id: None,
            };
            match send_message(
                s.db.as_ref(),
                s.store.as_ref(),
                s.mail_transport.as_ref(),
                &send_scope,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(_) => Redirect::see_other("/inbox?folder=sent").into_response(),
                Err(e) => {
                    let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                        .await
                        .unwrap_or_default();
                    let sendable: Vec<_> = mailboxes
                        .iter()
                        .filter(|m| send_scope.contains(&m.id))
                        .cloned()
                        .collect();
                    let folders = list_folders(s.db.as_ref(), &send_scope)
                        .await
                        .unwrap_or_default();
                    let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
                    let prefill = ComposePrefill {
                        mailbox_id: form.mailbox_id,
                        to: form.to,
                        cc: form.cc,
                        bcc: form.bcc,
                        subject: form.subject,
                        body_text: form.body_text,
                        in_reply_to: form.in_reply_to,
                    };
                    let ctx = ShellContext {
                        user: &user,
                        mailboxes: &mailboxes,
                        folders: &folders,
                        active_mailbox_id: Some(&prefill.mailbox_id),
                        active_nav: "compose",
                        branding: branding.as_ref(),
                        shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                            .await
                            .map(|preferences| preferences.shortcuts_enabled)
                            .unwrap_or(true),
                    };
                    let mut resp = Html(render_compose_page(
                        &ctx,
                        &sendable,
                        &prefill,
                        Some(&e.public_message()),
                    ))
                    .into_response();
                    *resp.status_mut() = e.status_code();
                    resp
                }
            }
        }
    })?;

    // GET /api/admin/users
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/users", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_users(s.db.as_ref(), &user).await {
                Ok(users) => Json(serde_json::json!({ "users": users })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/admin/users
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/users", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let input: CreateUserInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match create_user_with_mailbox(s.db.as_ref(), &user, &input, s.clock.now_unix()).await {
                Ok(created) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "admin.user.create",
                        Some(("user", &created.user.id)),
                        serde_json::json!({ "email": input.email }),
                    )
                    .await;
                    let mut resp = Json(created).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/admin/mailboxes/:id/access
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/mailboxes/:id/access", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let mailbox_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let input: GrantAccessInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match grant_mailbox_access(
                s.db.as_ref(),
                &user,
                &mailbox_id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "admin.mailbox_access.grant",
                        Some(("mailbox", &mailbox_id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "ok": true })).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // DELETE /api/admin/mailboxes/:id/access/:user_id
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/mailboxes/:id/access/:user_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let mailbox_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let target_user_id = match req.path_params().require("user_id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            match revoke_mailbox_access(s.db.as_ref(), &user, &mailbox_id, &target_user_id).await {
                Ok(true) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "admin.mailbox_access.revoke",
                        Some(("mailbox", &mailbox_id)),
                        serde_json::json!({ "user_id": target_user_id }),
                    )
                    .await;
                    Json(serde_json::json!({ "revoked": true })).into_response()
                }
                Ok(false) => {
                    GolError::NotFound("access grant not found".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/domains/:id/branding
    let s = Arc::clone(&state);
    let router = router.get("/api/domains/:id/branding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(e) => return e.into_response(),
            };
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            match get_domain_branding(s.db.as_ref(), &domain_id).await {
                Ok(branding) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "branding.update",
                        Some(("domain", &domain_id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(branding).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // PUT /api/admin/domains/:id/branding
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/domains/:id/branding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let input: BrandingInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match upsert_domain_branding(
                s.db.as_ref(),
                &user,
                &domain_id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(branding) => Json(branding).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/mailboxes/:id/forwarding
    let s = Arc::clone(&state);
    let router = router.get("/api/mailboxes/:id/forwarding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let mailbox_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let full_scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match list_forwarding_rules(s.db.as_ref(), &full_scope, &mailbox_id).await {
                Ok(rules) => Json(serde_json::json!({ "rules": rules })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/mailboxes/:id/forwarding
    let s = Arc::clone(&state);
    let router = router.post("/api/mailboxes/:id/forwarding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let mailbox_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let input: ForwardingInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let full_scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match create_forwarding_rule(
                s.db.as_ref(),
                &full_scope,
                &mailbox_id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(rule) => {
                    let mut resp = Json(rule).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // DELETE /api/forwarding/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/forwarding/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let rule_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let full_scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match delete_forwarding_rule(s.db.as_ref(), &full_scope, &rule_id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => {
                    GolError::NotFound("forwarding rule not found".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/contacts
    let s = Arc::clone(&state);
    let router = router.get("/api/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_contacts(s.db.as_ref(), &user.id).await {
                Ok(contacts) => Json(serde_json::json!({ "contacts": contacts })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/contacts
    let s = Arc::clone(&state);
    let router = router.post("/api/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let input: ContactInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match create_contact(s.db.as_ref(), &user.id, &input, s.clock.now_unix()).await {
                Ok(c) => {
                    let mut resp = Json(c).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // PUT /api/contacts/:id
    let s = Arc::clone(&state);
    let router = router.put("/api/contacts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(v) => v.to_owned(),
                Err(e) => return e.into_response(),
            };
            let input: ContactInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match update_contact(s.db.as_ref(), &user.id, &id, &input, s.clock.now_unix()).await {
                Ok(Some(c)) => Json(c).into_response(),
                Ok(None) => GolError::NotFound("contact not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/ai/chat (local context-aware mail assistant; strictly scoped by MailboxScope)
    let s = Arc::clone(&state);
    let router = router.post("/api/ai/chat", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct AiChatReq {
                prompt: String,
                #[serde(default)]
                message_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let payload: AiChatReq = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let prompt = payload.prompt.trim();
            if prompt.is_empty() {
                return GolError::BadRequest("prompt is required".to_owned()).into_response();
            }
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::ReadOnly,
            )
            .await
            {
                Ok(sc) => sc,
                Err(e) => return e.into_response(),
            };
            let msg_ctx = if let Some(ref mid) = payload.message_id {
                get_message_detail_with_options(s.db.as_ref(), &scope, mid, false)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let lower = prompt.to_ascii_lowercase();
            let (reply, draft_reply) = if let Some(detail) = msg_ctx {
                let sender = if detail.summary.sender_name.is_empty() {
                    detail.summary.sender_address.as_str()
                } else {
                    detail.summary.sender_name.as_str()
                };
                let body = if detail.body_text.trim().is_empty() {
                    detail.summary.snippet.as_str()
                } else {
                    detail.body_text.as_str()
                };
                if lower.contains("summar") {
                    let att_note = if detail.attachments.is_empty() {
                        String::new()
                    } else {
                        let names: Vec<&str> = detail
                            .attachments
                            .iter()
                            .map(|a| a.filename.as_str())
                            .collect();
                        format!("\n- Attachments: {}", names.join(", "))
                    };
                    (
                        format!(
                            "Summary of \"{}\":\n- From: {} <{}>\n- Key message: {}{}",
                            detail.summary.subject,
                            sender,
                            detail.summary.sender_address,
                            body.trim(),
                            att_note
                        ),
                        None,
                    )
                } else if lower.contains("reply") || lower.contains("draft") {
                    let draft = format!(
                        "Hi {},\n\nThanks for sending over \"{}\". I've reviewed the details and will follow up shortly with next steps.\n\nBest,\n{}",
                        sender, detail.summary.subject, user.display_name
                    );
                    (
                        format!("Suggested reply to {}:\n\n{}", sender, draft),
                        Some(draft),
                    )
                } else if lower.contains("action") || lower.contains("next step") {
                    let mut items = vec![format!(
                        "1. Review message from {} regarding \"{}\"",
                        sender, detail.summary.subject
                    )];
                    if !detail.attachments.is_empty() {
                        items.push(format!(
                            "2. Inspect {} attachment(s): {}",
                            detail.attachments.len(),
                            detail
                                .attachments
                                .iter()
                                .map(|a| a.filename.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    items.push(format!(
                        "{}. Reply to {} if confirmation or feedback is needed",
                        items.len() + 1,
                        detail.summary.sender_address
                    ));
                    (format!("Action items:\n{}", items.join("\n")), None)
                } else {
                    (
                        format!(
                            "Context from \"{}\" ({}):\n{}\n\nYou can ask me to summarize, list action items, or draft a reply.",
                            detail.summary.subject,
                            detail.summary.sender_address,
                            body.trim()
                        ),
                        None,
                    )
                }
            } else {
                (
                    "Select an email to summarize, extract action items, or draft a reply — or ask about your workspace.".to_owned(),
                    None,
                )
            };
            Json(serde_json::json!({
                "reply": reply,
                "draft_reply": draft_reply,
            }))
            .into_response()
        }
    })?;

    // DELETE /api/contacts/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/contacts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(v) => v.to_owned(),
                Err(e) => return e.into_response(),
            };
            match delete_contact(s.db.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => GolError::NotFound("contact not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/contacts.vcf
    let s = Arc::clone(&state);
    let router = router.get("/api/contacts.vcf", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_contacts(s.db.as_ref(), &user.id).await {
                Ok(contacts) => Binary {
                    content_type: "text/vcard; charset=utf-8".to_owned(),
                    body: bytes::Bytes::from(render_vcard(&contacts)),
                    content_disposition: Some("attachment; filename=\"contacts.vcf\"".to_owned()),
                }
                .into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/calendar/events
    let s = Arc::clone(&state);
    let router = router.get("/api/calendar/events", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Default, Deserialize)]
            struct CalQuery {
                from: Option<i64>,
                to: Option<i64>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let cq: CalQuery = req.query().unwrap_or_default();
            match list_calendar_events(s.db.as_ref(), &user.id, cq.from, cq.to).await {
                Ok(events) => Json(serde_json::json!({ "events": events })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/calendar/events
    let s = Arc::clone(&state);
    let router = router.post("/api/calendar/events", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let input: CalendarEventInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match create_calendar_event(s.db.as_ref(), &user.id, &input, s.clock.now_unix()).await {
                Ok(ev) => {
                    let mut resp = Json(ev).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // DELETE /api/calendar/events/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/calendar/events/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(v) => v.to_owned(),
                Err(e) => return e.into_response(),
            };
            match delete_calendar_event(s.db.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => {
                    GolError::NotFound("calendar event not found".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/calendar.ics
    let s = Arc::clone(&state);
    let router = router.get("/api/calendar.ics", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_calendar_events(s.db.as_ref(), &user.id, None, None).await {
                Ok(events) => Binary {
                    content_type: "text/calendar; charset=utf-8".to_owned(),
                    body: bytes::Bytes::from(render_icalendar(&events)),
                    content_disposition: Some("attachment; filename=\"calendar.ics\"".to_owned()),
                }
                .into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /.well-known/jmap
    let s = Arc::clone(&state);
    let router = router.get("/.well-known/jmap", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            Json(build_jmap_session(&user, &scope)).into_response()
        }
    })?;

    // POST /api/jmap
    let s = Arc::clone(&state);
    let router = router.post("/api/jmap", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let jmap_req: JmapRequest = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match execute_jmap(s.db.as_ref(), &scope, &jmap_req).await {
                Ok(res) => Json(res).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/mfa/totp/enroll
    let s = Arc::clone(&state);
    let router = router.post("/api/mfa/totp/enroll", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match enroll_totp(s.db.as_ref(), &user.id, &user.email, s.clock.now_unix()).await {
                Ok(enr) => Json(enr).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/mfa/totp/verify
    let s = Arc::clone(&state);
    let router = router.post("/api/mfa/totp/verify", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CodeBody {
                code: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let body: CodeBody = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match verify_and_enable_totp(s.db.as_ref(), &user.id, &body.code, s.clock.now_unix())
                .await
            {
                Ok(true) => Json(serde_json::json!({ "enabled": true })).into_response(),
                Ok(false) => GolError::Unauthorized("invalid totp code".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/mfa/verify
    let s = Arc::clone(&state);
    let router = router.post("/api/mfa/verify", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CodeBody {
                code: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let body: CodeBody = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match verify_mfa_or_recovery(s.db.as_ref(), &user.id, &body.code, s.clock.now_unix())
                .await
            {
                Ok(true) => Json(serde_json::json!({ "verified": true })).into_response(),
                Ok(false) => GolError::Unauthorized("invalid mfa code".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/passkeys/challenge
    let s = Arc::clone(&state);
    let router = router.post("/api/passkeys/challenge", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ChallengeBody {
                #[serde(default = "default_register_purpose")]
                purpose: String,
            }
            fn default_register_purpose() -> String {
                "register".to_owned()
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let body: ChallengeBody = req.json().unwrap_or(ChallengeBody {
                purpose: "register".to_owned(),
            });
            match issue_passkey_challenge(
                s.db.as_ref(),
                &user.id,
                &body.purpose,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(ch) => Json(ch).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/passkeys/register
    let s = Arc::clone(&state);
    let router = router.post("/api/passkeys/register", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let input: RegisterPasskeyInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            match register_passkey(s.db.as_ref(), &user.id, &input, s.clock.now_unix()).await {
                Ok(cred) => {
                    let mut resp = Json(cred).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/passkeys
    let s = Arc::clone(&state);
    let router = router.get("/api/passkeys", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_passkeys(s.db.as_ref(), &user.id).await {
                Ok(creds) => Json(serde_json::json!({ "credentials": creds })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/drive/files
    let s = Arc::clone(&state);
    let router = router.get("/api/drive/files", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match list_drive_files(s.db.as_ref(), &user.id).await {
                Ok(files) => Json(serde_json::json!({ "files": files })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/drive/files (raw body; filename via X-Filename header)
    let s = Arc::clone(&state);
    let router = router.post("/api/drive/files", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let filename = req
                .headers()
                .get("x-filename")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("upload.bin")
                .to_owned();
            let content_type = req
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_owned();
            let body = req.body().clone();
            match upload_drive_file(
                s.db.as_ref(),
                s.store.as_ref(),
                &user.id,
                &filename,
                &content_type,
                body,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(meta) => {
                    let mut resp = Json(meta).into_response();
                    *resp.status_mut() = StatusCode::CREATED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/drive/files/:id?disposition=inline|attachment
    let s = Arc::clone(&state);
    let router = router.get("/api/drive/files/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct DispQuery {
                disposition: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(v) => v.to_owned(),
                Err(e) => return e.into_response(),
            };
            let want_inline = req
                .query::<DispQuery>()
                .unwrap_or_default()
                .disposition
                .as_deref()
                == Some("inline");
            match download_drive_file(s.db.as_ref(), s.store.as_ref(), &user.id, &id).await {
                Ok(Some((meta, bytes))) => {
                    let safe_name = meta.filename.replace(['"', '\r', '\n', '\\'], "_");
                    let disp_kind = if want_inline && is_safe_inline_mime(&meta.content_type) {
                        "inline"
                    } else {
                        "attachment"
                    };
                    Binary {
                        content_type: meta.content_type,
                        body: bytes,
                        content_disposition: Some(format!("{disp_kind}; filename=\"{safe_name}\"")),
                    }
                    .into_response()
                }
                Ok(None) => GolError::NotFound("drive file not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // DELETE /api/drive/files/:id
    let s = Arc::clone(&state);
    let router = router.delete("/api/drive/files/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(v) => v.to_owned(),
                Err(e) => return e.into_response(),
            };
            match delete_drive_file(s.db.as_ref(), s.store.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => GolError::NotFound("drive file not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/admin/backup/export
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/backup/export", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            match export_backup(s.db.as_ref(), &user, s.clock.now_unix()).await {
                Ok(doc) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "backup.export",
                        None,
                        serde_json::json!({ "format_version": doc.format_version }),
                    )
                    .await;
                    Json(doc).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/admin/backup/restore
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/backup/restore", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let doc: BackupDocument = match req.json() {
                Ok(d) => d,
                Err(e) => return e.into_response(),
            };
            match restore_backup(s.db.as_ref(), &user, &doc).await {
                Ok(count) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "backup.restore",
                        None,
                        serde_json::json!({ "restored_rows": count }),
                    )
                    .await;
                    Json(serde_json::json!({ "restored_rows": count })).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/mailboxes/:id/import/mbox
    let s = Arc::clone(&state);
    let router = router.post("/api/mailboxes/:id/import/mbox", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let mailbox_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let full_scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let text = String::from_utf8_lossy(req.body()).into_owned();
            match import_mbox(
                s.db.as_ref(),
                s.store.as_ref(),
                &full_scope,
                &mailbox_id,
                &text,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(imported) => Json(serde_json::json!({ "imported": imported })).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /search (SSR dual-scope search view)
    let s = Arc::clone(&state);
    let router = router.get("/search", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct Q {
                q: Option<String>,
                mailbox_id: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let parsed = req.query::<Q>().unwrap_or_default();
            let q = parsed.q.unwrap_or_default();
            let (results, total) = if q.trim().is_empty() {
                (Vec::new(), 0)
            } else {
                search_messages_scoped(
                    s.db.as_ref(),
                    &scope,
                    parsed.mailbox_id.as_deref(),
                    &q,
                    PageRequest {
                        page: 1,
                        per_page: 25,
                    },
                )
                .await
                .map(|p| (p.items, p.total))
                .unwrap_or_else(|_| (Vec::new(), 0))
            };
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: parsed.mailbox_id.as_deref(),
                active_nav: "search",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_search_page(&ctx, &q, &results, total)).into_response()
        }
    })?;

    // GET /contacts (SSR contacts view)
    let s = Arc::clone(&state);
    let router = router.get("/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let contacts = list_contacts(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: "contacts",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_contacts_page(&ctx, &contacts)).into_response()
        }
    })?;

    // POST /contacts (SSR form handler with phone & notes)
    let s = Arc::clone(&state);
    let router = router.post("/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ContactForm {
                full_name: String,
                email: Option<String>,
                phone: Option<String>,
                organization: Option<String>,
                notes: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            if let Ok(form) = req.form::<ContactForm>() {
                let input = ContactInput {
                    full_name: form.full_name,
                    email: form.email.filter(|v| !v.trim().is_empty()),
                    phone: form.phone.filter(|v| !v.trim().is_empty()),
                    organization: form.organization.filter(|v| !v.trim().is_empty()),
                    notes: form.notes.filter(|v| !v.trim().is_empty()),
                };
                let _ = create_contact(s.db.as_ref(), &user.id, &input, s.clock.now_unix()).await;
            }
            Redirect::see_other("/contacts").into_response()
        }
    })?;

    // GET /calendar (SSR calendar view)
    let s = Arc::clone(&state);
    let router = router.get("/calendar", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let events = list_calendar_events(s.db.as_ref(), &user.id, None, None)
                .await
                .unwrap_or_default();
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: "calendar",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_calendar_page(&ctx, &events)).into_response()
        }
    })?;

    // GET /drive (SSR drive view)
    let s = Arc::clone(&state);
    let router = router.get("/drive", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let files = list_drive_files(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: "drive",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_drive_page(&ctx, &files)).into_response()
        }
    })?;

    // GET /admin and all Mailflare-style Admin & Workspace sub-pages
    let mut router = router;
    for &(route_path, section_slug) in &[
        ("/admin", "admin"),
        ("/accounts", "accounts"),
        ("/domains", "domains"),
        ("/mailboxes", "mailboxes"),
        ("/routing", "routing"),
        ("/webhooks", "webhooks"),
        ("/spam-filter", "spam-filter"),
        ("/backups", "backups"),
        ("/branding", "branding"),
        ("/activity", "activity"),
        ("/general", "general"),
        ("/api-keys", "api-keys"),
        ("/agent", "agent"),
        ("/licenses", "licenses"),
    ] {
        let s = Arc::clone(&state);
        router = router.get(route_path, move |req| {
            let s = Arc::clone(&s);
            async move {
                let Ok(user) = authenticate(&s, &req).await else {
                    return Redirect::found("/login").into_response();
                };
                let users = match list_users(s.db.as_ref(), &user).await {
                    Ok(u) => u,
                    Err(e) => return e.into_response(),
                };
                let scope = match resolve_mailbox_scope(
                    s.db.as_ref(),
                    &user.id,
                    MailboxPermission::ReadOnly,
                )
                .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
                let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                    .await
                    .unwrap_or_default();
                let folders = list_folders(s.db.as_ref(), &scope)
                    .await
                    .unwrap_or_default();
                let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
                let ctx = ShellContext {
                    user: &user,
                    mailboxes: &mailboxes,
                    folders: &folders,
                    active_mailbox_id: None,
                    active_nav: "admin",
                    branding: branding.as_ref(),
                    shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                        .await
                        .map(|preferences| preferences.shortcuts_enabled)
                        .unwrap_or(true),
                };
                Html(render_admin_section_page(
                    &ctx,
                    section_slug,
                    &users,
                    branding.as_ref(),
                ))
                .into_response()
            }
        })?;
    }

    // GET /settings
    let router = router.get("/settings", move |_req| async move {
        Redirect::found("/settings/account").into_response()
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/settings/:section", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let section = match req.path_params().require("section") {
                Ok(section) => section.to_owned(),
                Err(error) => return error.into_response(),
            };
            if ![
                "account",
                "inbox",
                "security",
                "api-keys",
                "app-passwords",
                "rules",
                "mailboxes",
                "import",
                "export",
            ]
            .contains(&section.as_str())
            {
                return GolError::NotFound("settings page not found".to_owned()).into_response();
            }
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(error) => return error.into_response(),
                };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            let passkeys = list_passkeys(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let active_nav = format!("settings:{section}");
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: &active_nav,
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|preferences| preferences.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_settings_page(&ctx, &passkeys, &section)).into_response()
        }
    })?;

    // GET /login (alias for sign-in page)
    let s = Arc::clone(&state);
    let router = router.get("/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            if authenticate(&s, &req).await.is_ok() {
                return Redirect::found("/inbox").into_response();
            }
            let branding = get_domain_branding(s.db.as_ref(), "dom_demo").await.ok();
            Html(render_login_page(None, branding.as_ref())).into_response()
        }
    })?;

    Ok(router)
}
