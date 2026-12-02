#![allow(missing_docs)]

use bytes::Bytes;
use gol::db::{Database, SqlValue};
use gol::http_client::HttpResponse;
use gol::realtime::EventPublisher;
use gol::testing::TestApp;
use http::StatusCode;
use mail_gol::access::{MailboxPermission, resolve_mailbox_scope};
use mail_gol::agent::{Provider, process_queued_job};
use mail_gol::seed::DEMO_ALICE_EMAIL;
use serde_json::Value;

#[path = "support/phase5.rs"]
mod support;

const ORIGIN: &str = "http://localhost:8787";

#[expect(
    clippy::expect_used,
    reason = "agent route tests need fixture setup failures"
)]
async fn set_provider_config(
    harness: &support::Harness,
    provider: Provider,
    model: &str,
    api_key: &str,
    monthly_token_budget: u64,
    max_tokens: u32,
) {
    let encrypted =
        mail_gol::secret_box::encrypt(&harness.secret_key, api_key).expect("encrypt provider key");
    let value = serde_json::json!({
        "provider":provider,
        "model":model,
        "api_key_encrypted":encrypted,
        "temperature":0.2,
        "max_tokens":max_tokens,
        "monthly_token_budget":monthly_token_budget,
    });
    harness
        .db
        .execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('ai_agent', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            &[
                SqlValue::from(value.to_string()),
                SqlValue::from(1_764_690_000_i64),
            ],
        )
        .await
        .expect("store agent configuration");
}

fn mock_response(body: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Bytes::from(body.to_owned()),
    }
}

#[expect(
    clippy::expect_used,
    reason = "outbound queue state is required for send assertions"
)]
async fn outbound_job_count(harness: &support::Harness) -> i64 {
    harness
        .db
        .query_one("SELECT COUNT(*) AS count FROM outbound_jobs", &[])
        .await
        .expect("outbound queue query")
        .expect("outbound queue count")
        .i64("count")
        .expect("outbound queue count value")
}

async fn login(app: &TestApp) -> String {
    support::login(app, DEMO_ALICE_EMAIL).await
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "agent persistence requires seeded database assertions"
)]
async fn local_agent_persists_history_settings_and_usage_report() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let settings = harness
        .app
        .put_json(
            "/api/agent/settings",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "enabled":true,
                "instructions":"Keep answers concise.",
                "allowed_tools":["search_messages","read_message"],
                "require_approval_before_send":true
            }),
            &headers,
        )
        .await;
    assert_eq!(settings.status(), StatusCode::OK);

    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"Hello assistant"}),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = serde_json::from_slice(response.body()).expect("chat response");
    assert!(!result["reply"].as_str().unwrap_or_default().is_empty());
    let conversation_id = result["conversation_id"].as_str().expect("conversation id");

    let history = harness
        .app
        .get("/api/agent/conversations", &[("cookie", cookie.as_str())])
        .await;
    assert_eq!(history.status(), StatusCode::OK);
    let history: Value = serde_json::from_slice(history.body()).expect("conversation list");
    assert_eq!(history["conversations"][0]["id"], conversation_id);

    let detail = harness
        .app
        .get(
            &format!("/api/agent/conversations/{conversation_id}"),
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(detail.status(), StatusCode::OK);
    let detail: Value = serde_json::from_slice(detail.body()).expect("conversation detail");
    assert_eq!(detail["messages"].as_array().map(Vec::len), Some(2));

    let usage = harness.db.query_one(
        "SELECT COUNT(*) AS count, SUM(input_tokens + output_tokens) AS tokens FROM ai_usage WHERE user_id = (SELECT id FROM users WHERE email = ?)",
        &[SqlValue::from(DEMO_ALICE_EMAIL)],
    ).await.expect("usage query").expect("usage row");
    assert_eq!(usage.i64("count").unwrap_or_default(), 1);
    assert!(usage.i64("tokens").unwrap_or_default() > 0);

    let mailbox_settings = harness
        .app
        .get(
            "/api/agent/settings?mailbox_id=mb_alice",
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(mailbox_settings.status(), StatusCode::OK);
    let mailbox_settings: Value =
        serde_json::from_slice(mailbox_settings.body()).expect("settings");
    assert_eq!(
        mailbox_settings["allowed_tools"],
        serde_json::json!(["search_messages", "read_message"])
    );

    let report = harness
        .app
        .get("/api/admin/ai-usage", &[("cookie", cookie.as_str())])
        .await;
    assert_eq!(report.status(), StatusCode::OK);
    let report: Value = serde_json::from_slice(report.body()).expect("AI usage report");
    assert_eq!(report["totals"]["requests"], 1);
    assert_eq!(report["daily"].as_array().map(Vec::len), Some(1));

    let user_id = harness
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("Alice ID query")
        .expect("Alice row")
        .text("id")
        .expect("Alice ID");
    let actor = mail_gol::repo::find_user_by_id(harness.db.as_ref(), &user_id)
        .await
        .expect("Alice lookup")
        .expect("Alice account");
    let backup = mail_gol::backup::export_backup(
        harness.db.as_ref(),
        &actor,
        harness.state.clock.now_unix(),
    )
    .await
    .expect("AI state backup");
    for table in [
        "mailbox_agent_settings",
        "agent_conversations",
        "agent_chat_messages",
    ] {
        assert!(
            backup.additional_tables.iter().any(|backup_table| {
                backup_table.table == table && !backup_table.rows.is_empty()
            })
        );
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "agent approval tests require provider and mail fixtures"
)]
async fn provider_send_tool_requires_approval_and_decision_is_idempotent() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider_config(&harness, Provider::OpenAi, "gpt-4o-mini", "mock-key", 0, 64).await;

    let tool_call = r#"{
        "choices":[{"message":{"tool_calls":[{
            "id":"call-send","type":"function",
            "function":{"name":"send_message","arguments":"{\"to\":[\"person@example.test\"],\"subject\":\"Agent test\",\"body_text\":\"Please review\"}"}
        }]}}],
        "usage":{"prompt_tokens":12,"completion_tokens":5}
    }"#;
    let final_answer = r#"{"choices":[{"message":{"content":"I prepared the message."}}],"usage":{"prompt_tokens":18,"completion_tokens":6}}"#;
    for response in [
        tool_call,
        final_answer,
        tool_call,
        final_answer,
        tool_call,
        final_answer,
    ] {
        harness
            .http
            .push_response(mock_response(response))
            .expect("queue provider response");
    }

    let mut approval_ids = Vec::new();
    for prompt in ["Send this message", "Prepare another message"] {
        let response = harness
            .app
            .post_json(
                "/api/ai/chat",
                &serde_json::json!({"mailbox_id":"mb_alice","prompt":prompt}),
                &headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(response.body()).expect("chat response");
        let approval = body["approval"].as_object().expect("approval card");
        assert_eq!(approval["to"], serde_json::json!(["person@example.test"]));
        approval_ids.push(approval["id"].as_str().expect("approval ID").to_owned());
    }

    let approved = harness
        .app
        .post_json(
            &format!("/api/agent/approvals/{}/decision", approval_ids[0]),
            &serde_json::json!({"approve":true}),
            &headers,
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    assert_eq!(outbound_job_count(&harness).await, 1);

    let duplicate = harness
        .app
        .post_json(
            &format!("/api/agent/approvals/{}/decision", approval_ids[0]),
            &serde_json::json!({"approve":true}),
            &headers,
        )
        .await;
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    assert_eq!(outbound_job_count(&harness).await, 1);

    let rejected = harness
        .app
        .post_json(
            &format!("/api/agent/approvals/{}/decision", approval_ids[1]),
            &serde_json::json!({"approve":false}),
            &headers,
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::OK);
    assert_eq!(outbound_job_count(&harness).await, 1);

    let settings = harness
        .app
        .put_json(
            "/api/agent/settings",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "enabled":true,
                "allowed_tools":["send_message"],
                "require_approval_before_send":false
            }),
            &headers,
        )
        .await;
    assert_eq!(settings.status(), StatusCode::OK);
    let direct = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"Send without approval"}),
            &headers,
        )
        .await;
    assert_eq!(direct.status(), StatusCode::OK);
    let direct: Value = serde_json::from_slice(direct.body()).expect("direct-send response");
    assert!(direct["approval"].is_null());
    assert_eq!(outbound_job_count(&harness).await, 2);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "budget tests require persisted configuration fixtures"
)]
async fn monthly_budget_rejects_calls_before_provider_or_usage_write() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider_config(&harness, Provider::OpenAi, "gpt-4o-mini", "mock-key", 1, 1).await;

    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"x"}),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        harness
            .db
            .query_one("SELECT COUNT(*) AS count FROM ai_usage", &[])
            .await
            .expect("usage query")
            .expect("usage row")
            .i64("count")
            .unwrap_or_default(),
        0
    );
    assert!(
        harness
            .http
            .recorded_requests()
            .expect("provider requests")
            .is_empty()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "scope isolation uses seeded mailbox messages"
)]
async fn tools_cannot_read_messages_outside_mailbox_scope() {
    let harness = support::setup().await;
    let alice_id = harness
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("Alice query")
        .expect("Alice")
        .text("id")
        .expect("user ID");
    harness
        .db
        .execute(
            "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, subject, snippet, body_text, is_read, is_starred, received_at)
         VALUES ('msg_bob_scope', 'mb_bob', 'fld_mb_bob_inbox', 'thr_bob_scope',
             '<scope@example.test>', 'Bob', 'sender@example.test', 'bob@example.test',
             'Private Bob message', 'private', 'private', 0, 0, ?)",
            &[SqlValue::from(1_764_690_000_i64)],
        )
        .await
        .expect("seed Bob-only message");
    let bob_message = harness
        .db
        .query_one(
            "SELECT id, thread_id FROM messages WHERE mailbox_id = 'mb_bob' LIMIT 1",
            &[],
        )
        .await
        .expect("Bob message query")
        .expect("Bob message");
    let bob_message_id = bob_message.text("id").expect("message ID");
    let bob_thread_id = bob_message.text("thread_id").expect("thread ID");
    let read_scope =
        resolve_mailbox_scope(harness.db.as_ref(), &alice_id, MailboxPermission::ReadOnly)
            .await
            .expect("read scope");
    let send_scope = resolve_mailbox_scope(
        harness.db.as_ref(),
        &alice_id,
        MailboxPermission::SendOnBehalf,
    )
    .await
    .expect("send scope");
    let result = mail_gol::agent::execute_tool(
        "read_message",
        &serde_json::json!({"id":bob_message_id}),
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &read_scope,
        &send_scope,
        &alice_id,
        1_764_690_000,
    )
    .await;
    assert!(result.is_err());
    let draft = mail_gol::agent::execute_tool(
        "draft_reply",
        &serde_json::json!({
            "mailbox_id":"mb_bob",
            "message_id":bob_message_id,
            "to":["someone@example.test"],
            "subject":"Unauthorized",
            "body_text":"No"
        }),
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &read_scope,
        &send_scope,
        &alice_id,
        1_764_690_000,
    )
    .await;
    assert!(draft.is_err());
    let threads = mail_gol::agent::execute_tool(
        "list_threads",
        &serde_json::json!({"limit":50}),
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &read_scope,
        &send_scope,
        &alice_id,
        1_764_690_000,
    )
    .await
    .expect("list scoped threads");
    assert!(!threads["items"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|thread| thread["thread_id"] == bob_thread_id)
    }));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "agent job test requires persisted queue fixtures"
)]
async fn queued_unread_summary_persists_progress_result_and_usage() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"summarize my unread"}),
            &[("cookie", cookie.as_str()), ("origin", ORIGIN)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(response.body()).expect("chat response");
    let job_id = body["job_id"].as_str().expect("agent job ID");
    assert_eq!(harness.queue.pending_len().expect("queue size"), 1);
    let events: Option<&dyn EventPublisher> = None;
    let result = process_queued_job(
        harness.db.as_ref(),
        job_id,
        1_764_690_001,
        events,
        harness.http.as_ref(),
        &harness.secret_key,
    )
    .await
    .expect("process agent job");
    assert!(result);
    let job = harness
        .db
        .query_one(
            "SELECT status, result FROM agent_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await
        .expect("job query")
        .expect("job");
    assert_eq!(job.text("status").unwrap_or_default(), "completed");
    assert!(
        !job.opt_text("result")
            .ok()
            .flatten()
            .unwrap_or_default()
            .is_empty()
    );
    let usage = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM ai_usage WHERE request_type = 'agent-job'",
            &[],
        )
        .await
        .expect("usage query")
        .expect("usage");
    assert_eq!(usage.i64("count").unwrap_or_default(), 1);
    assert!(
        harness
            .http
            .recorded_requests()
            .expect("local fallback request count")
            .is_empty()
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "queued provider test verifies completion and usage persistence"
)]
async fn queued_unread_summary_uses_configured_provider_and_records_usage() {
    let harness = support::setup().await;
    set_provider_config(
        &harness,
        Provider::OpenAi,
        "gpt-4o-mini",
        "agent-job-test-key",
        100_000,
        128,
    )
    .await;
    harness
        .http
        .push_response(mock_response(
            r#"{"choices":[{"message":{"content":"The unread mail includes a deployment digest and a reply request."}}],"usage":{"prompt_tokens":112,"completion_tokens":18}}"#,
        ))
        .expect("queue provider response");
    let cookie = login(&harness.app).await;
    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"summarize my unread"}),
            &[("cookie", cookie.as_str()), ("origin", ORIGIN)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(response.body()).expect("chat response");
    let job_id = body["job_id"].as_str().expect("agent job ID");
    process_queued_job(
        harness.db.as_ref(),
        job_id,
        1_764_690_001,
        None,
        harness.http.as_ref(),
        &harness.secret_key,
    )
    .await
    .expect("process configured-provider agent job");

    let job = harness
        .db
        .query_one(
            "SELECT status, result FROM agent_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await
        .expect("job query")
        .expect("job");
    assert_eq!(job.text("status").unwrap_or_default(), "completed");
    assert_eq!(
        job.opt_text("result").ok().flatten().as_deref(),
        Some("The unread mail includes a deployment digest and a reply request.")
    );
    let requests = harness.http.recorded_requests().expect("provider request");
    assert_eq!(requests.len(), 1);
    let request: Value = serde_json::from_slice(&requests[0].body).expect("provider request body");
    assert_eq!(request["model"], "gpt-4o-mini");
    assert!(
        request["messages"]
            .as_array()
            .is_some_and(|messages| messages.iter().any(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("Unread messages ("))
            }))
    );
    let usage = harness
        .db
        .query_one(
            "SELECT model, input_tokens, output_tokens FROM ai_usage WHERE request_type = 'agent-job'",
            &[],
        )
        .await
        .expect("usage query")
        .expect("usage row");
    assert_eq!(usage.text("model").unwrap_or_default(), "gpt-4o-mini");
    assert_eq!(usage.i64("input_tokens").unwrap_or_default(), 112);
    assert_eq!(usage.i64("output_tokens").unwrap_or_default(), 18);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "provider configuration test verifies key masking"
)]
async fn admin_provider_config_encrypts_and_masks_key_and_tests_connection() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let configured = harness
        .app
        .put_json(
            "/api/admin/agent",
            &serde_json::json!({
                "provider":"openai",
                "model":"gpt-4o-mini",
                "api_key":"secret-test-key",
                "temperature":0.2,
                "max_tokens":128,
                "monthly_token_budget":0
            }),
            &headers,
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    harness.http.push_response(mock_response(
        r#"{"choices":[{"message":{"content":"connected"}}],"usage":{"prompt_tokens":2,"completion_tokens":1}}"#,
    )).expect("queue provider test response");
    let test = harness
        .app
        .post_json("/api/admin/agent/test", &serde_json::json!({}), &headers)
        .await;
    assert_eq!(test.status(), StatusCode::OK);
    let test: Value = serde_json::from_slice(test.body()).expect("connection test response");
    assert_eq!(test["ok"], true);
    assert_eq!(test["model"], "gpt-4o-mini");

    let config = harness
        .app
        .get("/api/admin/agent", &[("cookie", cookie.as_str())])
        .await;
    assert_eq!(config.status(), StatusCode::OK);
    let config: Value = serde_json::from_slice(config.body()).expect("masked provider config");
    assert_eq!(config["provider"], "openai");
    assert_eq!(config["masked_key"], "••••••••");
    assert!(config["key_configured"].as_bool().unwrap_or(false));
    let stored = harness
        .db
        .query_one("SELECT value FROM app_settings WHERE key = 'ai_agent'", &[])
        .await
        .expect("stored settings query")
        .expect("stored settings")
        .text("value")
        .expect("stored value");
    assert!(!stored.contains("secret-test-key"));
}
