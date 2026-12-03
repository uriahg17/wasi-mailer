#![allow(missing_docs)]

use std::collections::BTreeSet;
use std::sync::Arc;

use http::{HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use wasi_forge::auth::password::hash_token_sha256;
use wasi_forge::db::SqlValue;
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::response::{Binary, Html, IntoResponse, Json, Response, append_header};
use wasi_forge::{Request, Router};

use crate::access::{MailboxPermission, resolve_mailbox_scope};
use crate::drive::{download_drive_file, list_drive_files, upload_drive_file};
use crate::outbound::{DraftInput, SendInput, save_draft, send_message};
use crate::pim::{
    CalendarEventInput, ContactInput, create_calendar_event, create_contact, delete_calendar_event,
    delete_contact, list_calendar_events, list_contacts, update_contact,
};
use crate::repo::{User, find_user_by_id, list_accessible_mailboxes};
use crate::routes::AppState;

const API_DOCS_JS: &str = include_str!("../static/api-docs.js");

fn api_docs_script_version() -> u64 {
    include_bytes!("../static/api-docs.js")
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

struct ApiPrincipal {
    user: User,
    scopes: BTreeSet<String>,
    mailbox_ids: Option<BTreeSet<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    cursor: Option<usize>,
    limit: Option<usize>,
    mailbox_id: Option<String>,
}

async fn authorize(state: &AppState, req: &Request, required_scope: &str) -> Result<ApiPrincipal> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::Unauthorized("Bearer API key required".to_owned()))?;
    let key_hash = hash_token_sha256(token);
    let now = state.clock.now_unix();
    let row = state
        .db
        .query_one(
            "SELECT k.id, k.user_id, k.scopes, k.mailbox_ids, u.disabled
             FROM api_keys k JOIN users u ON u.id = k.user_id
             WHERE k.key_hash = ? AND k.kind = 'personal' AND k.revoked_at IS NULL
               AND (k.expires_at IS NULL OR k.expires_at > ?)",
            &[SqlValue::from(key_hash.as_str()), SqlValue::from(now)],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("invalid API key".to_owned()))?;
    if row.bool("disabled")? {
        return Err(ForgeError::Unauthorized("invalid API key".to_owned()));
    }
    let scopes: BTreeSet<String> = row
        .text("scopes")?
        .split(',')
        .filter(|scope| !scope.is_empty())
        .map(str::to_owned)
        .collect();
    if !scopes.contains(required_scope) {
        return Err(ForgeError::Forbidden("API key scope denied".to_owned()));
    }
    let mailbox_ids = row
        .opt_text("mailbox_ids")?
        .filter(|ids| !ids.is_empty())
        .map(|ids| ids.split(',').map(str::to_owned).collect());
    state
        .db
        .execute(
            "UPDATE api_keys SET last_used_at = ?
             WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)",
            &[
                SqlValue::from(now),
                SqlValue::from(row.text("id")?),
                SqlValue::from(now.saturating_sub(60)),
            ],
        )
        .await?;
    let user = find_user_by_id(state.db.as_ref(), &row.text("user_id")?)
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("API key account not found".to_owned()))?;
    Ok(ApiPrincipal {
        user,
        scopes,
        mailbox_ids,
    })
}

async fn principal_mailboxes(state: &AppState, principal: &ApiPrincipal) -> Result<Vec<String>> {
    let accessible = list_accessible_mailboxes(state.db.as_ref(), &principal.user.id).await?;
    Ok(accessible
        .into_iter()
        .filter(|mailbox| {
            principal
                .mailbox_ids
                .as_ref()
                .is_none_or(|allowed| allowed.contains(&mailbox.id))
        })
        .map(|mailbox| mailbox.id)
        .collect())
}

fn mailbox_is_allowed(principal: &ApiPrincipal, mailbox_id: &str) -> bool {
    principal
        .mailbox_ids
        .as_ref()
        .is_none_or(|allowed| allowed.contains(mailbox_id))
}

fn query_limit(query: &PageQuery) -> usize {
    query.limit.unwrap_or(50).clamp(1, 100)
}

fn paginate<T: Serialize>(items: Vec<T>, query: &PageQuery) -> serde_json::Value {
    let offset = query.cursor.unwrap_or(0).min(items.len());
    let limit = query_limit(query);
    let has_more = items.len().saturating_sub(offset) > limit;
    let page = items
        .into_iter()
        .skip(offset)
        .take(limit)
        .collect::<Vec<_>>();
    serde_json::json!({
        "items": page,
        "next_cursor": has_more.then(|| offset.saturating_add(limit).to_string())
    })
}

fn api_error(error: ForgeError) -> Response {
    error.into_response()
}

fn mcp_response(body: serde_json::Value) -> Response {
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        "mcp-protocol-version",
        HeaderValue::from_static("2025-06-18"),
    );
    response
}

fn api_operation(
    summary: &str,
    success_code: &str,
    request_body: Option<serde_json::Value>,
    path_id: bool,
) -> serde_json::Value {
    let mut responses = serde_json::Map::new();
    responses.insert(
        success_code.to_owned(),
        serde_json::json!({"description":"Successful response"}),
    );
    for (code, description) in [
        ("400", "Invalid request"),
        ("401", "Bearer API key required or invalid"),
        ("403", "API key scope or mailbox restriction denied"),
        ("404", "Resource not found"),
    ] {
        responses.insert(
            code.to_owned(),
            serde_json::json!({"description":description}),
        );
    }
    let mut operation = serde_json::json!({
        "summary": summary,
        "responses": responses,
        "security": [{"BearerKey": []}]
    });
    if path_id {
        operation["parameters"] = serde_json::json!([{
            "name":"id","in":"path","required":true,"schema":{"type":"string"}
        }]);
    }
    if let Some(body) = request_body {
        operation["requestBody"] = body;
    }
    operation
}

fn json_request_body() -> serde_json::Value {
    serde_json::json!({
        "required": true,
        "content": {
            "application/json": {
                "schema": {"type":"object"}
            }
        }
    })
}

fn openapi_document() -> serde_json::Value {
    let mut paths = serde_json::Map::new();
    paths.insert(
        "/mailboxes".to_owned(),
        serde_json::json!({"get":api_operation("List accessible mailboxes","200",None,false)}),
    );
    paths.insert(
        "/folders".to_owned(),
        serde_json::json!({
            "get": {
                "summary":"List folders for an accessible mailbox",
                "parameters":[
                    {"name":"mailbox_id","in":"query","required":true,"schema":{"type":"string"}}
                ],
                "security":[{"BearerKey":[]}],
                "responses":{"200":{"description":"Folder page"},"401":{"description":"Invalid API key"},"403":{"description":"Mailbox restriction denied"}}
            }
        }),
    );
    paths.insert(
        "/messages".to_owned(),
        serde_json::json!({
            "get": {
                "summary":"List messages with cursor pagination",
                "parameters":[
                    {"name":"cursor","in":"query","schema":{"type":"string"}},
                    {"name":"limit","in":"query","schema":{"type":"integer","minimum":1,"maximum":100}},
                    {"name":"mailbox_id","in":"query","schema":{"type":"string"}}
                ],
                "security":[{"BearerKey":[]}],
                "responses":{"200":{"description":"Message page"},"401":{"description":"Invalid API key"},"403":{"description":"Scope or mailbox restriction denied"}}
            }
        }),
    );
    paths.insert(
        "/messages/{id}".to_owned(),
        serde_json::json!({"get":api_operation("Read a message","200",None,true)}),
    );
    paths.insert(
        "/messages/send".to_owned(),
        serde_json::json!({"post":api_operation("Send a message","202",Some(json_request_body()),false)}),
    );
    paths.insert(
        "/contacts".to_owned(),
        serde_json::json!({
            "get":api_operation("List contacts","200",None,false),
            "post":api_operation("Create a contact","201",Some(json_request_body()),false)
        }),
    );
    paths.insert(
        "/contacts/{id}".to_owned(),
        serde_json::json!({
            "put":api_operation("Update a contact","200",Some(json_request_body()),true),
            "delete":api_operation("Delete a contact","200",None,true)
        }),
    );
    paths.insert(
        "/calendar/events".to_owned(),
        serde_json::json!({
            "get":api_operation("List calendar events","200",None,false),
            "post":api_operation("Create a calendar event","201",Some(json_request_body()),false)
        }),
    );
    paths.insert(
        "/calendar/events/{id}".to_owned(),
        serde_json::json!({
            "put":api_operation("Update a calendar event","200",Some(json_request_body()),true),
            "delete":api_operation("Delete a calendar event","200",None,true)
        }),
    );
    paths.insert(
        "/drive/files".to_owned(),
        serde_json::json!({
            "get":api_operation("List Drive files","200",None,false),
            "post": {
                "summary":"Upload a Drive file",
                "security":[{"BearerKey":[]}],
                "requestBody":{"required":true,"content":{"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}},
                "responses":{"201":{"description":"Uploaded file metadata"},"401":{"description":"Invalid API key"},"403":{"description":"Drive scope required"}}
            }
        }),
    );
    paths.insert(
        "/drive/files/{id}/download".to_owned(),
        serde_json::json!({"get":api_operation("Download a Drive file","200",None,true)}),
    );

    serde_json::json!({
        "openapi": "3.1.0",
        "info": {
            "title": "WASI Mailer API",
            "version": "1.0.0",
            "description": "Bearer API keys are scoped and may be restricted to selected mailboxes. List endpoints return an items array and an optional next_cursor."
        },
        "servers": [{"url": "/api/v1"}],
        "components": {
            "securitySchemes": {
                "BearerKey": {"type": "http", "scheme": "bearer"}
            },
            "schemas": {
                "Error": {"type": "object", "properties": {
                    "error": {"type": "string"}, "message": {"type": "string"}
                }},
                "Page": {"type": "object", "properties": {
                    "items": {"type": "array", "items": {"type": "object"}},
                    "next_cursor": {"type": ["string", "null"]}
                }}
            }
        },
        "paths": paths
    })
}

pub fn register(router: Router, state: Arc<AppState>) -> Result<Router> {
    let router = router.get("/static/api-docs.js", |_req| async {
        let mut response = Binary {
            content_type: "application/javascript; charset=utf-8".to_owned(),
            body: bytes::Bytes::from_static(API_DOCS_JS.as_bytes()),
            content_disposition: None,
        }
        .into_response();
        append_header(&mut response, header::CACHE_CONTROL, "no-cache");
        response
    })?;

    let router = router.get("/api/v1/openapi.json", move |_req| async move {
        Json(openapi_document()).into_response()
    })?;

    let script_url = format!("/static/api-docs.js?v={}", api_docs_script_version());
    let html = format!(
        r#"<!doctype html><html lang="en" data-theme="dark"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>API docs — WASI Mailer</title><link rel="stylesheet" href="/static/app.css"></head><body><main class="login-shell"><section class="login-card api-docs-card"><div class="auth-links"><a href="/settings/api-keys">Back to API keys</a></div><h1>API documentation</h1><p class="login-sub">REST API v1 · Bearer API keys · OpenAPI 3.1</p><div id="api-docs"><p>Loading API schema…</p></div><p><a class="pill-btn" href="/api/v1/openapi.json">Open the OpenAPI JSON</a></p></section></main><script src="{script_url}" defer></script></body></html>"#
    );
    let router = router.get("/settings/api-docs", move |_req| {
        let html = html.clone();
        async move { Html(html).into_response() }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "messages:read").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            match list_accessible_mailboxes(s.db.as_ref(), &principal.user.id).await {
                Ok(mailboxes) => Json(paginate(
                    mailboxes
                        .into_iter()
                        .filter(|mailbox| mailbox_is_allowed(&principal, &mailbox.id))
                        .collect(),
                    &query,
                ))
                .into_response(),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "messages:read").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            let accessible_ids = match principal_mailboxes(&s, &principal).await {
                Ok(ids) => ids,
                Err(error) => return api_error(error),
            };
            let mailbox_id = match query.mailbox_id {
                Some(id) if accessible_ids.iter().any(|allowed| allowed == &id) => id,
                Some(_) => {
                    return api_error(ForgeError::Forbidden(
                        "API key mailbox restriction denied".to_owned(),
                    ));
                }
                None => {
                    return api_error(ForgeError::BadRequest("mailbox_id is required".to_owned()));
                }
            };
            match s
                .db
                .query(
                    "SELECT id, mailbox_id, slug, name, system_role, color, sort_order
                 FROM folders WHERE mailbox_id = ? ORDER BY sort_order, name",
                    &[SqlValue::from(mailbox_id.as_str())],
                )
                .await
            {
                Ok(rows) => {
                    let folders = rows
                        .into_iter()
                        .map(|row| {
                            serde_json::json!({
                                "id": row.text("id").unwrap_or_default(),
                                "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                                "slug": row.text("slug").unwrap_or_default(),
                                "name": row.text("name").unwrap_or_default(),
                                "system_role": row.opt_text("system_role").ok().flatten(),
                                "color": row.opt_text("color").ok().flatten(),
                                "sort_order": row.i64("sort_order").unwrap_or_default()
                            })
                        })
                        .collect::<Vec<_>>();
                    Json(serde_json::json!({"items": folders})).into_response()
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/messages", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "messages:read").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            let mut mailbox_ids = match principal_mailboxes(&s, &principal).await {
                Ok(ids) => ids,
                Err(error) => return api_error(error),
            };
            if let Some(selected) = query.mailbox_id.as_ref() {
                if !mailbox_ids.iter().any(|id| id == selected) {
                    return api_error(ForgeError::Forbidden("API key mailbox restriction denied".to_owned()));
                }
                mailbox_ids.retain(|id| id == selected);
            }
            if mailbox_ids.is_empty() {
                return Json(serde_json::json!({"items": [], "next_cursor": null})).into_response();
            }
            let limit = query_limit(&query);
            let offset = query.cursor.unwrap_or(0);
            let placeholders = vec!["?"; mailbox_ids.len()].join(", ");
            let sql = format!(
                "SELECT id, mailbox_id, subject, sender_name, sender_address, received_at, is_read, is_starred
                 FROM messages WHERE mailbox_id IN ({placeholders})
                 ORDER BY received_at DESC, id DESC LIMIT ? OFFSET ?"
            );
            let mut params = mailbox_ids.iter().map(|id| SqlValue::from(id.as_str())).collect::<Vec<_>>();
            params.push(SqlValue::from(i64::try_from(limit + 1).unwrap_or(101)));
            params.push(SqlValue::from(i64::try_from(offset).unwrap_or(i64::MAX)));
            match s.db.query(&sql, &params).await {
                Ok(mut rows) => {
                    let has_more = rows.len() > limit;
                    rows.truncate(limit);
                    let items = rows.into_iter().map(|row| serde_json::json!({
                        "id": row.text("id").unwrap_or_default(),
                        "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                        "subject": row.text("subject").unwrap_or_default(),
                        "sender_name": row.text("sender_name").unwrap_or_default(),
                        "sender_address": row.text("sender_address").unwrap_or_default(),
                        "received_at": row.i64("received_at").unwrap_or_default(),
                        "is_read": row.bool("is_read").unwrap_or(false),
                        "is_starred": row.bool("is_starred").unwrap_or(false)
                    })).collect::<Vec<_>>();
                    let next_cursor = has_more.then(|| offset.saturating_add(limit).to_string());
                    Json(serde_json::json!({"items": items, "next_cursor": next_cursor})).into_response()
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/messages/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "messages:read").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            let mailbox_ids = match principal_mailboxes(&s, &principal).await {
                Ok(ids) if !ids.is_empty() => ids,
                Ok(_) => return api_error(ForgeError::NotFound("message not found".to_owned())),
                Err(error) => return api_error(error),
            };
            let placeholders = vec!["?"; mailbox_ids.len()].join(", ");
            let sql = format!(
                "SELECT id, mailbox_id, subject, sender_address, sender_name, body_text, received_at
                 FROM messages WHERE id = ? AND mailbox_id IN ({placeholders})"
            );
            let mut params = vec![SqlValue::from(id.as_str())];
            params.extend(mailbox_ids.iter().map(|id| SqlValue::from(id.as_str())));
            match s.db.query_one(&sql, &params).await {
                Ok(Some(row)) => Json(serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                    "subject": row.text("subject").unwrap_or_default(),
                    "sender_address": row.text("sender_address").unwrap_or_default(),
                    "sender_name": row.text("sender_name").unwrap_or_default(),
                    "body_text": row.text("body_text").unwrap_or_default(),
                    "received_at": row.i64("received_at").unwrap_or_default()
                }))
                .into_response(),
                Ok(None) => api_error(ForgeError::NotFound("message not found".to_owned())),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/v1/messages/send", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "send").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let input: SendInput = match req.json() {
                Ok(input) => input,
                Err(error) => return api_error(error),
            };
            if !mailbox_is_allowed(&principal, &input.mailbox_id) {
                return api_error(ForgeError::Forbidden(
                    "API key mailbox restriction denied".to_owned(),
                ));
            }
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &principal.user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(scope) if scope.contains(&input.mailbox_id) => scope,
                Ok(_) => {
                    return api_error(ForgeError::Forbidden("send permission denied".to_owned()));
                }
                Err(error) => return api_error(error),
            };
            match send_message(
                s.db.as_ref(),
                s.store.as_ref(),
                s.transport_resolver.as_ref(),
                &scope,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(result) => {
                    let mut response = Json(serde_json::json!({"message": result})).into_response();
                    *response.status_mut() = StatusCode::ACCEPTED;
                    response
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "contacts").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            match list_contacts(s.db.as_ref(), &principal.user.id).await {
                Ok(items) => Json(paginate(items, &query)).into_response(),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/v1/contacts", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "contacts").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let input: ContactInput = match req.json() {
                Ok(input) => input,
                Err(error) => return api_error(error),
            };
            match create_contact(
                s.db.as_ref(),
                &principal.user.id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(contact) => {
                    let mut response = Json(contact).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/v1/contacts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "contacts").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            let input: ContactInput = match req.json() {
                Ok(input) => input,
                Err(error) => return api_error(error),
            };
            match update_contact(
                s.db.as_ref(),
                &principal.user.id,
                &id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(Some(contact)) => Json(contact).into_response(),
                Ok(None) => api_error(ForgeError::NotFound("contact not found".to_owned())),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/v1/contacts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "contacts").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            match delete_contact(s.db.as_ref(), &principal.user.id, &id).await {
                Ok(true) => Json(serde_json::json!({"deleted": true})).into_response(),
                Ok(false) => api_error(ForgeError::NotFound("contact not found".to_owned())),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/calendar/events", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "calendar").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            match list_calendar_events(s.db.as_ref(), &principal.user.id, None, None).await {
                Ok(items) => Json(paginate(items, &query)).into_response(),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/v1/calendar/events", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "calendar").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let input: CalendarEventInput = match req.json() {
                Ok(input) => input,
                Err(error) => return api_error(error),
            };
            match create_calendar_event(
                s.db.as_ref(),
                &principal.user.id,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(event) => {
                    let mut response = Json(event).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/v1/calendar/events/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "calendar").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            let input: CalendarEventInput = match req.json() {
                Ok(input) => input,
                Err(error) => return api_error(error),
            };
            if input.title.trim().is_empty()
                || input.ends_at < input.starts_at
                || input
                    .reminder_minutes
                    .is_some_and(|minutes| !matches!(minutes, 0 | 5 | 10 | 30 | 60))
            {
                return api_error(ForgeError::BadRequest("invalid calendar event".to_owned()));
            }
            match s
                .db
                .execute(
                    "UPDATE calendar_events
                     SET title = ?, description = ?, location = ?, starts_at = ?, ends_at = ?,
                         all_day = ?, reminder_minutes = ?, reminder_sent_at = NULL, updated_at = ?
                     WHERE id = ? AND user_id = ?",
                    &[
                        SqlValue::from(input.title.trim()),
                        SqlValue::from(input.description.clone()),
                        SqlValue::from(input.location.clone()),
                        SqlValue::from(input.starts_at),
                        SqlValue::from(input.ends_at),
                        SqlValue::from(input.all_day),
                        SqlValue::from(i64::from(input.reminder_minutes.unwrap_or(0))),
                        SqlValue::from(s.clock.now_unix()),
                        SqlValue::from(id.as_str()),
                        SqlValue::from(principal.user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => api_error(ForgeError::NotFound("calendar event not found".to_owned())),
                Ok(_) => match list_calendar_events(s.db.as_ref(), &principal.user.id, None, None)
                    .await
                {
                    Ok(events) => events.into_iter().find(|event| event.id == id).map_or_else(
                        || api_error(ForgeError::NotFound("calendar event not found".to_owned())),
                        |event| Json(event).into_response(),
                    ),
                    Err(error) => api_error(error),
                },
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/v1/calendar/events/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "calendar").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            match delete_calendar_event(s.db.as_ref(), &principal.user.id, &id).await {
                Ok(true) => Json(serde_json::json!({"deleted": true})).into_response(),
                Ok(false) => api_error(ForgeError::NotFound("calendar event not found".to_owned())),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/drive/files", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "drive").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let query: PageQuery = req.query().unwrap_or_default();
            match list_drive_files(s.db.as_ref(), &principal.user.id).await {
                Ok(items) => Json(paginate(items, &query)).into_response(),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/v1/drive/files", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "drive").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let filename = req
                .header_str(&http::HeaderName::from_static("x-filename"))
                .unwrap_or("upload.bin");
            let content_type = req
                .header_str(&header::CONTENT_TYPE)
                .unwrap_or("application/octet-stream");
            match upload_drive_file(
                s.db.as_ref(),
                s.store.as_ref(),
                &principal.user.id,
                filename,
                content_type,
                req.body().clone(),
                s.clock.now_unix(),
            )
            .await
            {
                Ok(file) => {
                    let mut response = Json(file).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/v1/drive/files/:id/download", move |req| {
        let s = Arc::clone(&s);
        async move {
            let principal = match authorize(&s, &req, "drive").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return api_error(error),
            };
            match download_drive_file(s.db.as_ref(), s.store.as_ref(), &principal.user.id, &id)
                .await
            {
                Ok(Some((file, body))) => Binary {
                    content_type: file.content_type,
                    body,
                    content_disposition: Some(format!(
                        "attachment; filename=\"{}\"",
                        file.filename.replace(['"', '\r', '\n'], "_")
                    )),
                }
                .into_response(),
                Ok(None) => api_error(ForgeError::NotFound("drive file not found".to_owned())),
                Err(error) => api_error(error),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/mcp", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Some(version) = req
                .headers()
                .get("mcp-protocol-version")
                .and_then(|value| value.to_str().ok())
            else {
                return api_error(ForgeError::BadRequest(
                    "MCP-Protocol-Version: 2025-06-18 is required".to_owned(),
                ));
            };
            if version != "2025-06-18" {
                return api_error(ForgeError::BadRequest(
                    "unsupported MCP protocol version".to_owned(),
                ));
            }
            let body: serde_json::Value = match req.json() {
                Ok(body) => body,
                Err(error) => return api_error(error),
            };
            let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
            let method = body.get("method").and_then(serde_json::Value::as_str).unwrap_or("");
            if method == "notifications/initialized" {
                let mut response = StatusCode::ACCEPTED.into_response();
                response.headers_mut().insert(
                    "mcp-protocol-version",
                    HeaderValue::from_static("2025-06-18"),
                );
                return response;
            }
            if method == "initialize"
                && body
                    .get("params")
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(serde_json::Value::as_str)
                    != Some("2025-06-18")
            {
                return mcp_response(serde_json::json!({
                    "jsonrpc":"2.0","id":id,
                    "error":{"code":-32602,"message":"protocolVersion must be 2025-06-18"}
                }));
            }
            let principal = match authorize(&s, &req, "mcp").await {
                Ok(principal) => principal,
                Err(error) => return api_error(error),
            };
            let result = match method {
                "initialize" => serde_json::json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "wasi-mailer", "version": env!("CARGO_PKG_VERSION")}
                }),
                "tools/list" => {
                    let mut tools = vec![
                        serde_json::json!({"name":"search_messages","description":"Search messages in authorized mailboxes","inputSchema":{"type":"object","properties":{"query":{"type":"string"},"mailbox_id":{"type":"string"},"limit":{"type":"integer"}},"required":["query"]}}),
                        serde_json::json!({"name":"read_message","description":"Read a message in an authorized mailbox","inputSchema":{"type":"object","properties":{"message_id":{"type":"string"}},"required":["message_id"]}}),
                        serde_json::json!({"name":"list_mailboxes","description":"List mailboxes allowed by this key","inputSchema":{"type":"object","properties":{}}}),
                        serde_json::json!({"name":"draft_reply","description":"Create a draft reply to a message","inputSchema":{"type":"object","properties":{"message_id":{"type":"string"},"mailbox_id":{"type":"string"},"body_text":{"type":"string"}},"required":["message_id","mailbox_id"]}}),
                        serde_json::json!({"name":"list_events","description":"List calendar events","inputSchema":{"type":"object","properties":{}}}),
                    ];
                    if principal.scopes.contains("send") {
                        tools.push(serde_json::json!({"name":"send_message","description":"Send a message from an authorized mailbox","inputSchema":{"type":"object","properties":{"mailbox_id":{"type":"string"},"to":{"type":"array","items":{"type":"string"}},"subject":{"type":"string"},"body_text":{"type":"string"}},"required":["mailbox_id","to","subject","body_text"]}}));
                    }
                    serde_json::json!({"tools": tools})
                }
                "tools/call" => {
                    let params = body.get("params").cloned().unwrap_or_default();
                    let name = params.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
                    let args = params.get("arguments").cloned().unwrap_or_default();
                    match call_tool(&s, &principal, name, &args).await {
                        Ok(value) => serde_json::json!({
                            "content": [{"type":"text","text": value.to_string()}],
                            "structuredContent": value,
                            "isError": false
                        }),
                        Err(error) => serde_json::json!({
                            "content": [{"type":"text","text": error.public_message()}],
                            "isError": true
                        }),
                    }
                }
                _ => {
                    return mcp_response(serde_json::json!({
                        "jsonrpc":"2.0",
                        "id":id,
                        "error":{"code":-32601,"message":"Method not found"}
                    }));
                }
            };
            mcp_response(serde_json::json!({
                "jsonrpc":"2.0",
                "id":id,
                "result":result
            }))
        }
    })?;

    Ok(router)
}

async fn call_tool(
    state: &AppState,
    principal: &ApiPrincipal,
    name: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value> {
    let mailbox_ids = principal_mailboxes(state, principal).await?;
    let requested_mailbox = args.get("mailbox_id").and_then(serde_json::Value::as_str);
    if requested_mailbox.is_some_and(|id| !mailbox_ids.iter().any(|allowed| allowed == id)) {
        return Err(ForgeError::Forbidden(
            "API key mailbox restriction denied".to_owned(),
        ));
    }
    match name {
        "list_mailboxes" => {
            let items = list_accessible_mailboxes(state.db.as_ref(), &principal.user.id)
                .await?
                .into_iter()
                .filter(|mailbox| mailbox_is_allowed(principal, &mailbox.id))
                .collect::<Vec<_>>();
            Ok(serde_json::json!({"items": items}))
        }
        "search_messages" => {
            let query = args
                .get("query")
                .and_then(serde_json::Value::as_str)
                .filter(|query| !query.trim().is_empty())
                .ok_or_else(|| ForgeError::BadRequest("query is required".to_owned()))?;
            if mailbox_ids.is_empty() {
                return Ok(serde_json::json!({"items": []}));
            }
            let placeholders = vec!["?"; mailbox_ids.len()].join(", ");
            let sql = format!(
                "SELECT id, mailbox_id, subject, sender_address, received_at
                 FROM messages WHERE mailbox_id IN ({placeholders})
                 AND (subject LIKE ? OR body_text LIKE ?)
                 ORDER BY received_at DESC, id DESC LIMIT ?"
            );
            let mut params = mailbox_ids
                .iter()
                .map(|id| SqlValue::from(id.as_str()))
                .collect::<Vec<_>>();
            let pattern = format!("%{}%", query.trim());
            params.push(SqlValue::from(pattern.as_str()));
            params.push(SqlValue::from(pattern.as_str()));
            let limit = args
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 100);
            params.push(SqlValue::from(i64::try_from(limit).unwrap_or(20)));
            let rows = state.db.query(&sql, &params).await?;
            Ok(
                serde_json::json!({"items": rows.into_iter().map(|row| serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                "subject": row.text("subject").unwrap_or_default(),
                "sender_address": row.text("sender_address").unwrap_or_default(),
                "received_at": row.i64("received_at").unwrap_or_default()
            })).collect::<Vec<_>>()}),
            )
        }
        "read_message" => {
            let id = args
                .get("message_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ForgeError::BadRequest("message_id is required".to_owned()))?;
            if mailbox_ids.is_empty() {
                return Err(ForgeError::NotFound("message not found".to_owned()));
            }
            let placeholders = vec!["?"; mailbox_ids.len()].join(", ");
            let sql = format!(
                "SELECT id, mailbox_id, subject, sender_address, sender_name, body_text, received_at
                 FROM messages WHERE id = ? AND mailbox_id IN ({placeholders})"
            );
            let mut params = vec![SqlValue::from(id)];
            params.extend(mailbox_ids.iter().map(|id| SqlValue::from(id.as_str())));
            let row = state
                .db
                .query_one(&sql, &params)
                .await?
                .ok_or_else(|| ForgeError::NotFound("message not found".to_owned()))?;
            Ok(serde_json::json!({
                "id": row.text("id")?,
                "mailbox_id": row.text("mailbox_id")?,
                "subject": row.text("subject")?,
                "sender_address": row.text("sender_address")?,
                "sender_name": row.text("sender_name")?,
                "body_text": row.text("body_text")?,
                "received_at": row.i64("received_at")?
            }))
        }
        "draft_reply" => {
            let id = args
                .get("message_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ForgeError::BadRequest("message_id is required".to_owned()))?;
            let mailbox_id = requested_mailbox
                .ok_or_else(|| ForgeError::BadRequest("mailbox_id is required".to_owned()))?;
            let row = state
                .db
                .query_one(
                    "SELECT sender_address, subject FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[SqlValue::from(id), SqlValue::from(mailbox_id)],
                )
                .await?
                .ok_or_else(|| ForgeError::NotFound("message not found".to_owned()))?;
            let body_text = args
                .get("body_text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Thanks for your message. I’ll follow up shortly.")
                .to_owned();
            let draft = DraftInput {
                mailbox_id: mailbox_id.to_owned(),
                to: vec![row.text("sender_address")?],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: format!("Re: {}", row.text("subject")?),
                body_text,
                body_html: None,
                in_reply_to: None,
                references: None,
                attachments: Vec::new(),
            };
            let send_scope = resolve_mailbox_scope(
                state.db.as_ref(),
                &principal.user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await?;
            let result = save_draft(
                state.db.as_ref(),
                state.store.as_ref(),
                &send_scope,
                &draft,
                state.clock.now_unix(),
            )
            .await?;
            Ok(serde_json::to_value(result).unwrap_or_default())
        }
        "send_message" => {
            if !principal.scopes.contains("send") {
                return Err(ForgeError::Forbidden(
                    "API key send scope denied".to_owned(),
                ));
            }
            let input: SendInput = serde_json::from_value(args.clone())
                .map_err(|_| ForgeError::BadRequest("invalid send_message arguments".to_owned()))?;
            if !mailbox_is_allowed(principal, &input.mailbox_id) {
                return Err(ForgeError::Forbidden(
                    "API key mailbox restriction denied".to_owned(),
                ));
            }
            let scope = resolve_mailbox_scope(
                state.db.as_ref(),
                &principal.user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await?;
            let result = send_message(
                state.db.as_ref(),
                state.store.as_ref(),
                state.transport_resolver.as_ref(),
                &scope,
                &input,
                state.clock.now_unix(),
            )
            .await?;
            Ok(serde_json::to_value(result).unwrap_or_default())
        }
        "list_events" => {
            let events =
                list_calendar_events(state.db.as_ref(), &principal.user.id, None, None).await?;
            Ok(serde_json::json!({"items": events}))
        }
        _ => Err(ForgeError::BadRequest("unknown tool".to_owned())),
    }
}
