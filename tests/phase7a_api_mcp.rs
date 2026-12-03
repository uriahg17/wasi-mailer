#![allow(missing_docs)]

use http::{Method, StatusCode};
use std::sync::atomic::{AtomicU64, Ordering};
use wasi_forge::auth::password::hash_token_sha256;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::testing::TestApp;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

#[expect(
    clippy::expect_used,
    reason = "API test fixtures need actionable failures"
)]
async fn issue_key(harness: &support::Harness, scopes: &str, mailbox_ids: Option<&str>) -> String {
    static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
    let key_number = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let key_id = format!("key_api_test_{key_number}");
    let token = format!("mg_api_test_secret_{key_number}");
    let user_id = harness
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("query API-key owner")
        .expect("API-key owner")
        .text("id")
        .expect("owner ID");
    let key_hash = hash_token_sha256(&token);
    harness
        .db
        .execute(
            "INSERT INTO api_keys
                (id, user_id, name, key_hash, key_prefix, kind, scopes, mailbox_ids, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, 'personal', ?, ?, ?, NULL)",
            &[
                SqlValue::from(key_id),
                SqlValue::from(user_id),
                SqlValue::from("API test key"),
                SqlValue::from(key_hash),
                SqlValue::from(format!("mg_api_{key_number}")),
                SqlValue::from(scopes),
                SqlValue::from(mailbox_ids),
                SqlValue::from(1_764_690_000_i64),
            ],
        )
        .await
        .expect("insert API key");
    token
}

async fn bearer_get(app: &TestApp, path: &str, token: &str) -> wasi_forge::response::Response {
    let authorization = format!("Bearer {token}");
    app.get(path, &[("authorization", authorization.as_str())])
        .await
}

#[expect(clippy::expect_used, reason = "MCP requests need valid JSON fixtures")]
async fn post_mcp(
    app: &TestApp,
    token: &str,
    body: serde_json::Value,
) -> wasi_forge::response::Response {
    let authorization = format!("Bearer {token}");
    let headers = [
        ("authorization", authorization.as_str()),
        ("mcp-protocol-version", "2025-06-18"),
        ("content-type", "application/json"),
    ];
    app.request(
        Method::POST,
        "/mcp",
        &headers,
        serde_json::to_vec(&body).expect("MCP request body").into(),
    )
    .await
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "API route regressions need actionable context"
)]
async fn api_scope_mailbox_and_cursor_pagination() {
    let harness = support::setup().await;
    let openapi = harness.app.get("/api/v1/openapi.json", &[]).await;
    assert_eq!(openapi.status(), StatusCode::OK);
    let schema: serde_json::Value =
        serde_json::from_slice(openapi.body()).expect("OpenAPI document");
    assert_eq!(schema["openapi"], "3.1.0");
    assert!(schema["paths"]["/messages"].is_object());
    for path in schema["paths"].as_object().expect("OpenAPI paths").values() {
        for operation in path.as_object().expect("path operations").values() {
            assert!(operation["responses"].is_object());
        }
    }
    let docs = harness.app.get("/settings/api-docs", &[]).await;
    assert_eq!(docs.status(), StatusCode::OK);
    let docs_html = String::from_utf8_lossy(docs.body());
    assert!(docs_html.contains("/static/api-docs.js?v="));
    let docs_js = harness
        .app
        .get("/static/api-docs.js?v=content-hash", &[])
        .await;
    assert_eq!(docs_js.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(docs_js.body()).contains("api/v1/openapi.json"));
    let no_read_key = issue_key(&harness, "contacts", None).await;
    assert_eq!(
        bearer_get(&harness.app, "/api/v1/messages", &no_read_key)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let alice_mailboxes = wasi_mailer::repo::list_accessible_mailboxes(
        harness.db.as_ref(),
        &harness
            .db
            .query_one(
                "SELECT id FROM users WHERE email = ?",
                &[SqlValue::from(DEMO_ALICE_EMAIL)],
            )
            .await
            .expect("query Alice")
            .expect("Alice row")
            .text("id")
            .expect("Alice ID"),
    )
    .await
    .expect("Alice mailboxes");
    let alice_mailbox = alice_mailboxes
        .iter()
        .find(|mailbox| mailbox.id == "mb_alice")
        .expect("Alice personal mailbox")
        .id
        .clone();
    let bob_mailbox = "mb_bob";

    let foreign_restriction = issue_key(&harness, "messages:read", Some(bob_mailbox)).await;
    let denied = bearer_get(
        &harness.app,
        &format!("/api/v1/messages?mailbox_id={bob_mailbox}"),
        &foreign_restriction,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let read_key = issue_key(&harness, "messages:read", Some(&alice_mailbox)).await;
    let first = bearer_get(&harness.app, "/api/v1/messages?limit=1", &read_key).await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_json: serde_json::Value =
        serde_json::from_slice(first.body()).expect("first API page JSON");
    let first_item = first_json["items"][0]["id"]
        .as_str()
        .expect("first item ID");
    let next = first_json["next_cursor"]
        .as_str()
        .expect("next cursor exists");
    let second = bearer_get(
        &harness.app,
        &format!("/api/v1/messages?limit=1&cursor={next}"),
        &read_key,
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second_json: serde_json::Value =
        serde_json::from_slice(second.body()).expect("second API page JSON");
    assert_ne!(
        second_json["items"][0]["id"].as_str(),
        Some(first_item),
        "cursor pages must not repeat the first item"
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "MCP route regressions need actionable context"
)]
async fn mcp_initialize_tools_call_scope_and_foreign_mailbox() {
    let harness = support::setup().await;
    let read_key = issue_key(&harness, "mcp", None).await;
    let initialize = post_mcp(
        &harness.app,
        &read_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-06-18"}
        }),
    )
    .await;
    assert_eq!(initialize.status(), StatusCode::OK);
    let initialize_json: serde_json::Value =
        serde_json::from_slice(initialize.body()).expect("initialize JSON");
    assert_eq!(initialize_json["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        initialize
            .headers()
            .get("mcp-protocol-version")
            .and_then(|value| value.to_str().ok()),
        Some("2025-06-18")
    );
    let wrong_version = post_mcp(
        &harness.app,
        &read_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":9,"method":"initialize",
            "params":{"protocolVersion":"2024-11-05"}
        }),
    )
    .await;
    let wrong_version_json: serde_json::Value =
        serde_json::from_slice(wrong_version.body()).expect("version error JSON");
    assert_eq!(wrong_version_json["error"]["code"], -32602);

    let tools = post_mcp(
        &harness.app,
        &read_key,
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    assert_eq!(tools.status(), StatusCode::OK);
    let tools_json: serde_json::Value =
        serde_json::from_slice(tools.body()).expect("tools/list JSON");
    assert!(
        tools_json["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .any(|tool| tool["name"] == "search_messages")
    );
    assert!(
        !tools_json["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .any(|tool| tool["name"] == "send_message")
    );

    let mailbox_call = post_mcp(
        &harness.app,
        &read_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"list_mailboxes","arguments":{}}
        }),
    )
    .await;
    assert_eq!(mailbox_call.status(), StatusCode::OK);
    let mailbox_json: serde_json::Value =
        serde_json::from_slice(mailbox_call.body()).expect("mailbox tool JSON");
    assert!(!mailbox_json["result"]["isError"].as_bool().unwrap_or(true));

    let draft_call = post_mcp(
        &harness.app,
        &read_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"draft_reply","arguments":{"message_id":"msg_alice_1","mailbox_id":"mb_alice","body_text":"I’ll review this."}}
        }),
    )
    .await;
    let draft_json: serde_json::Value =
        serde_json::from_slice(draft_call.body()).expect("draft reply tool JSON");
    assert!(!draft_json["result"]["isError"].as_bool().unwrap_or(true));

    let send_key = issue_key(&harness, "mcp,send", Some("mb_alice")).await;
    let send_tools = post_mcp(
        &harness.app,
        &send_key,
        serde_json::json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}),
    )
    .await;
    let send_tools_json: serde_json::Value =
        serde_json::from_slice(send_tools.body()).expect("send tools JSON");
    assert!(
        send_tools_json["result"]["tools"]
            .as_array()
            .expect("send tools array")
            .iter()
            .any(|tool| tool["name"] == "send_message")
    );
    let send_call = post_mcp(
        &harness.app,
        &send_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"send_message","arguments":{
                "mailbox_id":"mb_alice","to":["recipient@example.test"],
                "subject":"MCP test","body_text":"Queued by MCP."
            }}
        }),
    )
    .await;
    let send_json: serde_json::Value =
        serde_json::from_slice(send_call.body()).expect("send tool JSON");
    assert!(!send_json["result"]["isError"].as_bool().unwrap_or(true));

    let foreign_message = "msg_team_1";
    let foreign_mailbox = harness
        .db
        .query_one(
            "SELECT mailbox_id FROM messages WHERE id = ?",
            &[SqlValue::from(foreign_message)],
        )
        .await
        .expect("query foreign message mailbox")
        .expect("foreign message exists")
        .text("mailbox_id")
        .expect("foreign mailbox ID");
    assert_eq!(foreign_mailbox, "mb_team");
    let alice_id = harness
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("query Alice")
        .expect("Alice row")
        .text("id")
        .expect("Alice ID");
    let alice_mailboxes =
        wasi_mailer::repo::list_accessible_mailboxes(harness.db.as_ref(), &alice_id)
            .await
            .expect("Alice mailboxes");
    assert!(
        alice_mailboxes
            .iter()
            .any(|mailbox| mailbox.id == foreign_mailbox)
    );
    let alice_mailbox = alice_mailboxes
        .iter()
        .find(|mailbox| mailbox.id == "mb_alice")
        .expect("Alice personal mailbox");
    let restricted_key = issue_key(&harness, "mcp", Some(&alice_mailbox.id)).await;
    let foreign_call = post_mcp(
        &harness.app,
        &restricted_key,
        serde_json::json!({
            "jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":"read_message","arguments":{"message_id":foreign_message}}
        }),
    )
    .await;
    assert_eq!(foreign_call.status(), StatusCode::OK);
    let foreign_json: serde_json::Value =
        serde_json::from_slice(foreign_call.body()).expect("foreign tool JSON");
    assert_eq!(foreign_json["result"]["isError"], true);

    let missing_mcp_scope = issue_key(&harness, "messages:read", None).await;
    let missing = post_mcp(
        &harness.app,
        &missing_mcp_scope,
        serde_json::json!({"jsonrpc":"2.0","id":8,"method":"tools/list"}),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::FORBIDDEN);
}
