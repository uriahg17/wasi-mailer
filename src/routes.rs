//! HTTP API and server-rendered HTML route registration for `mail-gol` Milestone A.

use std::sync::Arc;

use gol::auth::{
    DEFAULT_SESSION_COOKIE, DEFAULT_SESSION_TTL_SECS, DbSessionStore, SessionStore,
    build_session_cookie, clear_session_cookie, extract_session_token, password,
};
use gol::db::Database;
use gol::error::{GolError, Result};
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
use crate::repo::{
    User, find_user_by_id, find_user_for_login, get_attachment, get_message_detail_with_options,
    is_safe_inline_mime, list_accessible_mailboxes, list_folders, list_messages,
    move_message_to_folder, set_message_read, set_message_starred,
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
    Ok(user)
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
                    let mut resp = Json(serde_json::json!({ "user": user })).into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/auth/logout
    let s = Arc::clone(&state);
    let router = router.post("/api/auth/logout", move |req| {
        let s = Arc::clone(&s);
        async move {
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
            match list_messages(
                s.db.as_ref(),
                &scope,
                q.folder.as_deref(),
                q.mailbox_id.as_deref(),
                page_req,
            )
            .await
            {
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
                Ok(b) => Json(b).into_response(),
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
                Ok((_user, cookie)) => {
                    let mut resp = Redirect::see_other("/inbox").into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Err(_) => {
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
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let q: MessageListQuery = req.query().unwrap_or_default();
            let folder = q.folder.as_deref().unwrap_or("inbox");
            let page_num = q.page.unwrap_or(1).max(1);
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
            let page = match list_messages(
                s.db.as_ref(),
                &scope,
                Some(folder),
                q.mailbox_id.as_deref(),
                PageRequest {
                    page: page_num,
                    per_page: 50,
                },
            )
            .await
            {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: q.mailbox_id.as_deref(),
                active_nav: folder,
                branding: branding.as_ref(),
            };
            Html(render_inbox_page(
                &ctx,
                folder,
                &page.items,
                page.total,
                page_num,
            ))
            .into_response()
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
                Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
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
                Ok(true) => Json(serde_json::json!({ "revoked": true })).into_response(),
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
            if let Err(e) = authenticate(&s, &req).await {
                return e.into_response();
            }
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            match get_domain_branding(s.db.as_ref(), &domain_id).await {
                Ok(branding) => Json(branding).into_response(),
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
                Ok(doc) => Json(doc).into_response(),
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
                Ok(count) => Json(serde_json::json!({ "restored_rows": count })).into_response(),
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

    // GET /settings (SSR appearance, privacy, and security settings)
    let s = Arc::clone(&state);
    let router = router.get("/settings", move |req| {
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
            let passkeys = list_passkeys(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: "settings",
                branding: branding.as_ref(),
            };
            Html(render_settings_page(&ctx, &passkeys)).into_response()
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
