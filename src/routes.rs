//! HTTP API and server-rendered HTML route registration for `mail-gol` Milestone A.

use std::sync::Arc;

use gol::auth::{
    DEFAULT_SESSION_COOKIE, DEFAULT_SESSION_TTL_SECS, DbSessionStore, SessionStore,
    build_session_cookie, clear_session_cookie, extract_session_token, password,
};
use gol::db::Database;
use gol::error::{GolError, Result};
use gol::middleware::{OriginCsrfMiddleware, RequestIdMiddleware, SecurityHeadersMiddleware};
use gol::response::{Binary, Html, IntoResponse, Json, Redirect, Response, append_header};
use gol::storage::ObjectStore;
use gol::{PageRequest, Request, Router};
use http::{StatusCode, header};
use serde::Deserialize;

use crate::access::{MailboxPermission, resolve_mailbox_scope};
use crate::repo::{
    User, find_user_by_id, find_user_for_login, get_attachment, get_message_detail, list_folders,
    list_messages,
};
use crate::views::{render_inbox_page, render_login_page, render_message_page};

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

    // GET /api/messages/:id
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            match get_message_detail(s.db.as_ref(), &scope, &msg_id).await {
                Ok(Some(detail)) => Json(detail).into_response(),
                Ok(None) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/attachments/:id
    let s = Arc::clone(&state);
    let router = router.get("/api/attachments/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(u) => u,
                Err(e) => return e.into_response(),
            };
            let att_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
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
                    Binary {
                        content_type: record.meta.content_type,
                        body: data.bytes,
                        content_disposition: Some(format!("attachment; filename=\"{safe_name}\"")),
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
                Html(render_login_page(None)).into_response()
            }
        }
    })?;

    // HTML Shell: POST /login
    let s = Arc::clone(&state);
    let router = router.post("/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            let payload: LoginPayload = match req.form() {
                Ok(p) => p,
                Err(_) => {
                    let mut resp: Response =
                        Html(render_login_page(Some("Invalid login form"))).into_response();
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
                    let mut resp: Response =
                        Html(render_login_page(Some("Invalid email or password"))).into_response();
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
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let folders = match list_folders(s.db.as_ref(), &scope).await {
                Ok(f) => f,
                Err(e) => return e.into_response(),
            };
            let page = match list_messages(
                s.db.as_ref(),
                &scope,
                Some(folder),
                q.mailbox_id.as_deref(),
                PageRequest::default(),
            )
            .await
            {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            Html(render_inbox_page(&user, &folders, folder, &page.items)).into_response()
        }
    })?;

    // HTML Shell: GET /messages/:id
    let s = Arc::clone(&state);
    let router = router.get("/messages/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let msg_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(e) => return e.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(sc) => sc,
                    Err(e) => return e.into_response(),
                };
            let folders = match list_folders(s.db.as_ref(), &scope).await {
                Ok(f) => f,
                Err(e) => return e.into_response(),
            };
            match get_message_detail(s.db.as_ref(), &scope, &msg_id).await {
                Ok(Some(detail)) => {
                    Html(render_message_page(&user, &folders, &detail)).into_response()
                }
                Ok(None) => GolError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    Ok(router)
}
