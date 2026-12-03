//! RFC 8620 / RFC 8621 JMAP Core & Mail subset (`/.well-known/jmap` and `POST /api/jmap`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasi_forge::PageRequest;
use wasi_forge::db::Database;
use wasi_forge::error::Result;

use crate::access::MailboxScope;
use crate::repo::{User, get_message_detail, list_folders, list_messages_by_folder};

/// JMAP Core capability URN.
pub const JMAP_CORE_CAP: &str = "urn:ietf:params:jmap:core";
/// JMAP Mail capability URN.
pub const JMAP_MAIL_CAP: &str = "urn:ietf:params:jmap:mail";

/// Builds the RFC 8620 JMAP Session Resource for `user` and `scope`.
#[must_use]
pub fn build_jmap_session(user: &User, scope: &MailboxScope) -> Value {
    let primary_account = scope
        .mailbox_ids()
        .first()
        .cloned()
        .unwrap_or_else(|| user.id.clone());
    let mut accounts = serde_json::Map::new();
    for mb_id in scope.mailbox_ids() {
        accounts.insert(
            mb_id.clone(),
            json!({
                "name": mb_id,
                "isPersonal": true,
                "isReadOnly": false,
                "accountCapabilities": {
                    JMAP_MAIL_CAP: {}
                }
            }),
        );
    }

    json!({
        "capabilities": {
            JMAP_CORE_CAP: {
                "maxSizeUpload": 26_214_400,
                "maxConcurrentUpload": 4,
                "maxSizeRequest": 10_485_760,
                "maxConcurrentRequests": 4,
                "maxCallsInRequest": 16,
                "maxObjectsInGet": 256,
                "maxObjectsInSet": 128,
                "collationAlgorithms": ["i;ascii-casemap"]
            },
            JMAP_MAIL_CAP: {
                "maxMailboxesPerEmail": 1,
                "maxMailboxDepth": 1,
                "maxSizeMailboxName": 255,
                "maxSizeAttachmentsPerEmail": 26_214_400,
                "emailQuerySortOptions": ["receivedAt"],
                "mayCreateTopLevelMailbox": false
            }
        },
        "accounts": accounts,
        "primaryAccounts": {
            JMAP_MAIL_CAP: primary_account
        },
        "username": user.email,
        "apiUrl": "/api/jmap",
        "downloadUrl": "/api/attachments/{blobId}",
        "uploadUrl": "/api/drafts",
        "eventSourceUrl": "/api/events",
        "state": "1"
    })
}

/// Incoming RFC 8620 JMAP request envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct JmapRequest {
    /// Requested capability URNs.
    #[serde(default)]
    pub using: Vec<String>,
    /// Ordered list of `[methodName, arguments, callId]` invocations.
    #[serde(rename = "methodCalls", default)]
    pub method_calls: Vec<(String, Value, String)>,
}

/// Outgoing RFC 8620 JMAP response envelope.
#[derive(Debug, Clone, Serialize)]
pub struct JmapResponse {
    /// Ordered list of `[methodName, responsePayload, callId]` responses.
    #[serde(rename = "methodResponses")]
    pub method_responses: Vec<(String, Value, String)>,
    /// Current session state token.
    #[serde(rename = "sessionState")]
    pub session_state: String,
}

/// Dispatches JMAP `methodCalls` strictly within `scope`.
pub async fn execute_jmap(
    db: &dyn Database,
    scope: &MailboxScope,
    req: &JmapRequest,
) -> Result<JmapResponse> {
    let mut responses = Vec::with_capacity(req.method_calls.len());

    for (method, args, call_id) in &req.method_calls {
        let account_id = args
            .get("accountId")
            .and_then(Value::as_str)
            .unwrap_or_default();

        if !account_id.is_empty() && !scope.contains(account_id) {
            responses.push((
                "error".to_owned(),
                json!({ "type": "accountNotFound" }),
                call_id.clone(),
            ));
            continue;
        }

        match method.as_str() {
            "Mailbox/get" => {
                let folders = list_folders(db, scope).await?;
                let filtered: Vec<_> = folders
                    .into_iter()
                    .filter(|f| account_id.is_empty() || f.mailbox_id == account_id)
                    .map(|f| {
                        json!({
                            "id": f.id,
                            "name": f.name,
                            "role": f.slug,
                            "unreadEmails": f.unread_count,
                        })
                    })
                    .collect();
                responses.push((
                    "Mailbox/get".to_owned(),
                    json!({
                        "accountId": account_id,
                        "state": "1",
                        "list": filtered,
                        "notFound": []
                    }),
                    call_id.clone(),
                ));
            }
            "Email/query" => {
                let folder = args
                    .get("filter")
                    .and_then(|f| f.get("inMailbox"))
                    .and_then(Value::as_str);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(25)
                    .clamp(1, 100);
                let mb_filter = if account_id.is_empty() {
                    None
                } else {
                    Some(account_id)
                };
                let page = list_messages_by_folder(
                    db,
                    scope,
                    folder,
                    mb_filter,
                    PageRequest {
                        page: 1,
                        per_page: limit,
                    },
                )
                .await?;
                let ids: Vec<String> = page.items.into_iter().map(|m| m.id).collect();
                responses.push((
                    "Email/query".to_owned(),
                    json!({
                        "accountId": account_id,
                        "queryState": "1",
                        "canCalculateChanges": false,
                        "position": 0,
                        "total": page.total,
                        "ids": ids
                    }),
                    call_id.clone(),
                ));
            }
            "Email/get" => {
                let ids = args
                    .get("ids")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut list = Vec::new();
                let mut not_found = Vec::new();
                for id_val in ids {
                    let Some(id_str) = id_val.as_str() else {
                        continue;
                    };
                    match get_message_detail(db, scope, id_str).await? {
                        Some(detail) => {
                            list.push(json!({
                                "id": detail.summary.id,
                                "threadId": detail.summary.thread_id,
                                "subject": detail.summary.subject,
                                "preview": detail.summary.snippet,
                                "from": [{
                                    "name": detail.summary.sender_name,
                                    "email": detail.summary.sender_address
                                }],
                                "receivedAt": detail.summary.received_at,
                                "textBody": detail.body_text,
                                "htmlBody": detail.body_html_sanitized,
                            }));
                        }
                        None => not_found.push(id_str.to_owned()),
                    }
                }
                responses.push((
                    "Email/get".to_owned(),
                    json!({
                        "accountId": account_id,
                        "state": "1",
                        "list": list,
                        "notFound": not_found
                    }),
                    call_id.clone(),
                ));
            }
            _ => {
                responses.push((
                    "error".to_owned(),
                    json!({ "type": "unknownMethod" }),
                    call_id.clone(),
                ));
            }
        }
    }

    Ok(JmapResponse {
        method_responses: responses,
        session_state: "1".to_owned(),
    })
}
