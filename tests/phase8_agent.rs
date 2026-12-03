#![allow(missing_docs)]

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
use std::sync::Arc;

use bytes::Bytes;
use http::StatusCode;
use serde_json::Value;
#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
use tokio::net::TcpListener;
#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
use tokio::task::JoinHandle;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::http_client::HttpResponse;
use wasi_forge::realtime::EventPublisher;
use wasi_forge::testing::TestApp;
use wasi_mailer::access::{MailboxPermission, resolve_mailbox_scope};
use wasi_mailer::agent::{Provider, process_queued_job};
#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
use wasi_mailer::routes::{AppState, build_router};
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

const ORIGIN: &str = "http://localhost:8787";

async fn set_provider_config(
    harness: &support::Harness,
    provider: Provider,
    model: &str,
    api_key: &str,
    monthly_token_budget: u64,
    max_tokens: u32,
) {
    set_provider_config_with_base(
        harness,
        provider,
        model,
        api_key,
        monthly_token_budget,
        max_tokens,
        "",
    )
    .await;
}

#[expect(
    clippy::expect_used,
    reason = "agent route tests need fixture setup failures"
)]
async fn set_provider_config_with_base(
    harness: &support::Harness,
    provider: Provider,
    model: &str,
    api_key: &str,
    monthly_token_budget: u64,
    max_tokens: u32,
    base_url: &str,
) {
    let encrypted = wasi_mailer::secret_box::encrypt(&harness.secret_key, api_key)
        .expect("encrypt provider key");
    let value = serde_json::json!({
        "provider":provider,
        "model":model,
        "api_key_encrypted":encrypted,
        "base_url":base_url,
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

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
#[expect(
    clippy::expect_used,
    reason = "local mock server setup failures should identify the socket operation"
)]
async fn local_provider_mock(
    status: u16,
    response_body: &'static str,
) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local provider mock");
    let port = listener.local_addr().expect("provider mock address").port();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept provider request");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        let mut header_end = None;
        let mut content_length = 0_usize;
        loop {
            let read = stream
                .read(&mut buffer)
                .await
                .expect("read provider request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if header_end.is_none()
                && let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n")
            {
                let end = index + 4;
                let headers = String::from_utf8_lossy(&request[..end]);
                content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                header_end = Some(end);
            }
            if header_end.is_some_and(|end| request.len() >= end + content_length) {
                break;
            }
        }
        let reason = if status == 200 { "OK" } else { "Unauthorized" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len(),
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write provider mock response");
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://localhost:{port}"), task)
}

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
#[expect(
    clippy::expect_used,
    reason = "route setup failures should identify test fixture problems"
)]
fn app_with_provider_http(
    harness: &support::Harness,
    provider_http: Arc<dyn wasi_forge::http_client::HttpClient>,
) -> TestApp {
    let state = Arc::new(AppState {
        db: Arc::clone(&harness.state.db),
        store: Arc::clone(&harness.state.store),
        queue: Arc::clone(&harness.state.queue),
        transport_resolver: Arc::clone(&harness.state.transport_resolver),
        provider_http,
        #[cfg(feature = "workers")]
        workers_ai: None,
        vapid_subject: harness.state.vapid_subject.clone(),
        rate_limiter: Arc::clone(&harness.state.rate_limiter),
        events: Arc::clone(&harness.state.events),
        clock: Arc::clone(&harness.state.clock),
        secure_cookies: harness.state.secure_cookies,
        secret_key: harness.state.secret_key,
        secret_is_default: harness.state.secret_is_default,
        relay_secret: harness.state.relay_secret.clone(),
        allowed_origins: harness.state.allowed_origins.clone(),
    });
    TestApp::new(build_router(state).expect("test router"))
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

#[cfg(all(feature = "serve", not(target_arch = "wasm32")))]
#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "provider integration test requires local server and database assertions"
)]
async fn compatible_providers_use_live_mock_http_and_surface_upstream_errors() {
    let harness = support::setup().await;
    let provider_http = wasi_mailer::webhooks::runtime_http_client().expect("native HTTP client");
    let app = app_with_provider_http(&harness, provider_http);
    let cookie = support::login(&app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let success_cases = [
        (
            Provider::OpenAiCompatible,
            "openai-mock",
            "/v1",
            r#"{"choices":[{"message":{"content":"mock OpenAI-compatible reply"}}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#,
            "mock OpenAI-compatible reply",
            "/v1/chat/completions",
        ),
        (
            Provider::AnthropicCompatible,
            "anthropic-mock",
            "/v1",
            r#"{"content":[{"type":"text","text":"mock Anthropic-compatible reply"}],"usage":{"input_tokens":6,"output_tokens":3}}"#,
            "mock Anthropic-compatible reply",
            "/v1/messages",
        ),
        (
            Provider::Gemini,
            "gemini-mock",
            "",
            r#"{"candidates":[{"content":{"parts":[{"text":"mock Gemini reply"}]}}],"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":4}}"#,
            "mock Gemini reply",
            "/v1beta/models/gemini-mock:generateContent",
        ),
    ];
    for (provider, model, base_suffix, response_body, expected_reply, expected_path) in
        success_cases
    {
        let (mock_base, server) = local_provider_mock(200, response_body).await;
        let base_url = format!("{mock_base}{base_suffix}");
        set_provider_config_with_base(
            &harness,
            provider.clone(),
            model,
            "test-key",
            0,
            128,
            &base_url,
        )
        .await;
        let response = app
            .post_json(
                "/api/ai/chat",
                &serde_json::json!({"mailbox_id":"mb_alice","prompt":"Mock provider test"}),
                &headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let result: Value = serde_json::from_slice(response.body()).expect("provider reply");
        assert_eq!(result["reply"], expected_reply);
        let request = server.await.expect("mock server task");
        assert!(request.starts_with(&format!("POST {expected_path} HTTP/1.1")));
        assert!(request.to_ascii_lowercase().contains("test-key"));
    }

    for (provider, model, base_suffix, expected_path) in [
        (
            Provider::OpenAiCompatible,
            "openai-mock",
            "/v1",
            "/v1/chat/completions",
        ),
        (
            Provider::AnthropicCompatible,
            "anthropic-mock",
            "/v1",
            "/v1/messages",
        ),
        (
            Provider::Gemini,
            "gemini-mock",
            "",
            "/v1beta/models/gemini-mock:generateContent",
        ),
    ] {
        let (mock_base, server) =
            local_provider_mock(401, r#"{"error":{"message":"invalid x-api-key test-key"}}"#).await;
        let base_url = format!("{mock_base}{base_suffix}");
        set_provider_config_with_base(&harness, provider, model, "test-key", 0, 128, &base_url)
            .await;
        let response = app
            .post_json(
                "/api/ai/chat",
                &serde_json::json!({"mailbox_id":"mb_alice","prompt":"Mock provider error test"}),
                &headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let result: Value = serde_json::from_slice(response.body()).expect("provider error");
        assert_eq!(result["provider_status"], 401);
        let error = result["error"].as_str().expect("provider error text");
        assert!(error.contains("error 401"));
        assert!(error.contains("invalid x-api-key"));
        assert!(!error.contains("test-key"));
        assert!(result.get("reply").is_none());
        let request = server.await.expect("mock server task");
        assert!(request.starts_with(&format!("POST {expected_path} HTTP/1.1")));
    }

    let usage = harness
        .db
        .query_one(
            "SELECT SUM(input_tokens) AS input_tokens, SUM(output_tokens) AS output_tokens FROM ai_usage WHERE request_type = 'chat'",
            &[],
        )
        .await
        .expect("provider usage query")
        .expect("provider usage row");
    assert_eq!(usage.i64("input_tokens").unwrap_or_default(), 18);
    assert_eq!(usage.i64("output_tokens").unwrap_or_default(), 9);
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
    let actor = wasi_mailer::repo::find_user_by_id(harness.db.as_ref(), &user_id)
        .await
        .expect("Alice lookup")
        .expect("Alice account");
    let backup = wasi_mailer::backup::export_backup(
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
    assert!(
        backup
            .additional_tables
            .iter()
            .any(|backup_table| backup_table.table == "agent_chat_attachments")
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "chat history regression requires provider and database assertions"
)]
async fn chat_history_keeps_user_before_assistant_within_same_second() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider_config(
        &harness,
        Provider::Anthropic,
        "claude-3-5-sonnet-latest",
        "mock-key",
        0,
        64,
    )
    .await;
    for answer in ["First answer", "Second answer"] {
        harness
            .http
            .push_response(mock_response(&format!(
                r#"{{"content":[{{"type":"text","text":"{answer}"}}],"usage":{{"input_tokens":12,"output_tokens":2}}}}"#
            )))
            .expect("queue Anthropic response");
    }

    let first = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({"mailbox_id":"mb_alice","prompt":"First question"}),
            &headers,
        )
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first: Value = serde_json::from_slice(first.body()).expect("first chat response");
    let conversation_id = first["conversation_id"].as_str().expect("conversation ID");
    harness
        .db
        .execute(
            "UPDATE agent_chat_messages
             SET id = CASE role WHEN 'user' THEN 'zzz_user' ELSE 'aaa_assistant' END
             WHERE conversation_id = ?",
            &[SqlValue::from(conversation_id)],
        )
        .await
        .expect("set deterministic same-second IDs");

    let second = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "conversation_id":conversation_id,
                "prompt":"Second question"
            }),
            &headers,
        )
        .await;
    assert_eq!(second.status(), StatusCode::OK);

    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded Anthropic requests");
    let request: Value = serde_json::from_slice(&requests[1].body).expect("second request body");
    let messages = request["messages"].as_array().expect("chat messages");
    assert_eq!(
        messages
            .iter()
            .map(|message| message["role"].as_str().expect("message role"))
            .collect::<Vec<_>>(),
        ["user", "assistant", "user"]
    );
    assert_eq!(messages[0]["content"], "First question");
    assert_eq!(messages[1]["content"], "First answer");
    assert_eq!(messages[2]["content"], "Second question");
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
    let result = wasi_mailer::agent::execute_tool(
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
    let draft = wasi_mailer::agent::execute_tool(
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
    let threads = wasi_mailer::agent::execute_tool(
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
    reason = "list messages scope test requires mailbox and message fixtures"
)]
async fn list_messages_tool_filters_unread_inbox_within_scope() {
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
    assert!(!read_scope.mailbox_ids().is_empty());
    let placeholders = std::iter::repeat_n("?", read_scope.mailbox_ids().len())
        .collect::<Vec<_>>()
        .join(",");
    let scope_params = read_scope
        .mailbox_ids()
        .iter()
        .map(|id| SqlValue::from(id.as_str()))
        .collect::<Vec<_>>();
    harness
        .db
        .execute(
            &format!("UPDATE messages SET is_read = 1 WHERE mailbox_id IN ({placeholders})"),
            &scope_params,
        )
        .await
        .expect("mark existing scoped messages read");

    let alice_inbox = harness
        .db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'inbox'",
            &[],
        )
        .await
        .expect("Alice inbox query")
        .expect("Alice inbox")
        .text("id")
        .expect("Alice inbox ID");
    let alice_archive = harness
        .db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'archive'",
            &[],
        )
        .await
        .expect("Alice archive query")
        .expect("Alice archive")
        .text("id")
        .expect("Alice archive ID");
    let bob_inbox = harness
        .db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_bob' AND slug = 'inbox'",
            &[],
        )
        .await
        .expect("Bob inbox query")
        .expect("Bob inbox")
        .text("id")
        .expect("Bob inbox ID");

    for (id, mailbox_id, folder, is_read) in [
        ("msg_list_unread", "mb_alice", alice_inbox.as_str(), 0_i64),
        ("msg_list_read", "mb_alice", alice_inbox.as_str(), 1_i64),
        (
            "msg_list_archive",
            "mb_alice",
            alice_archive.as_str(),
            0_i64,
        ),
        ("msg_list_bob", "mb_bob", bob_inbox.as_str(), 0_i64),
    ] {
        let rfc_message_id = format!("<{id}@example.test>");
        let subject = format!("Subject {id}");
        harness
            .db
            .execute(
                "INSERT INTO messages
                 (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name,
                  sender_address, recipient_addresses, subject, snippet, body_text,
                  is_read, is_starred, received_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(id),
                    SqlValue::from(mailbox_id),
                    SqlValue::from(folder),
                    SqlValue::from(id),
                    SqlValue::from(rfc_message_id),
                    SqlValue::from("Test Sender"),
                    SqlValue::from("sender@example.test"),
                    SqlValue::from("alice@example.test"),
                    SqlValue::from(subject),
                    SqlValue::from("Test snippet"),
                    SqlValue::from("Test body"),
                    SqlValue::from(is_read),
                    SqlValue::from(0_i64),
                    SqlValue::from(1_764_690_000_i64),
                ],
            )
            .await
            .expect("insert scoped message fixture");
    }

    let result = wasi_mailer::agent::execute_tool(
        "list_messages",
        &serde_json::json!({"unread_only":true}),
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &read_scope,
        &send_scope,
        &alice_id,
        1_764_690_000,
    )
    .await
    .expect("list unread inbox messages");
    let items = result["items"].as_array().expect("message items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "msg_list_unread");
    assert_eq!(items[0]["subject"], "Subject msg_list_unread");
    assert_eq!(items[0]["sender"], "sender@example.test");
    assert_eq!(items[0]["sender_name"], "Test Sender");
    assert_eq!(items[0]["is_read"], false);
    assert_eq!(result["unread_count"], 1);
    assert!(!items.iter().any(|message| message["id"] == "msg_list_bob"));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "message-context test requires provider and message fixtures"
)]
async fn chat_with_message_id_puts_message_in_system_prompt() {
    let harness = support::setup().await;
    let cookie = login(&harness.app).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider_config(
        &harness,
        Provider::Anthropic,
        "claude-3-5-sonnet-latest",
        "mock-key",
        0,
        64,
    )
    .await;
    harness
        .http
        .push_response(mock_response(
            r#"{"content":[{"type":"text","text":"Context noted."}],"usage":{"input_tokens":10,"output_tokens":2}}"#,
        ))
        .expect("queue Anthropic response");
    let message = harness
        .db
        .query_one(
            "SELECT id, subject FROM messages WHERE mailbox_id = 'mb_alice' ORDER BY received_at DESC LIMIT 1",
            &[],
        )
        .await
        .expect("message query")
        .expect("Alice message");
    let message_id = message.text("id").expect("message ID");
    let subject = message.text("subject").expect("message subject");
    let user_name = harness
        .db
        .query_one(
            "SELECT display_name FROM users WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("display name query")
        .expect("Alice display name")
        .text("display_name")
        .expect("display name");

    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "message_id":message_id,
                "prompt":"Tell me what this email is about."
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded Anthropic request");
    let request: Value = serde_json::from_slice(&requests[0].body).expect("request body");
    let system = request["system"].as_str().expect("system prompt");
    let expected_utc =
        chrono::DateTime::<chrono::Utc>::from_timestamp(harness.state.clock.now_unix(), 0)
            .expect("test clock timestamp")
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    assert!(system.contains(&subject));
    assert!(system.contains("this email"));
    assert!(system.contains(&user_name));
    assert!(system.contains(&expected_utc));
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
        .post_json("/api/admin/ai/test", &serde_json::json!({}), &headers)
        .await;
    assert_eq!(test.status(), StatusCode::OK);
    let test: Value = serde_json::from_slice(test.body()).expect("connection test response");
    assert_eq!(test["ok"], true);
    assert_eq!(test["model"], "gpt-4o-mini");
    assert_eq!(test["provider"], "openai");
    assert_eq!(test["reply"], "connected");
    assert!(test["latency_ms"].as_u64().is_some());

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

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "AI test endpoint assertions require fixture and audit rows"
)]
async fn admin_ai_test_uses_unsaved_form_values_and_rejects_non_admins() {
    let harness = support::setup().await;
    let alice_cookie = login(&harness.app).await;
    let headers = [("cookie", alice_cookie.as_str()), ("origin", ORIGIN)];
    harness
        .http
        .push_response(mock_response(
            r#"{"choices":[{"message":{"content":"OK"}}],"usage":{"prompt_tokens":4,"completion_tokens":1}}"#,
        ))
        .expect("queue unsaved provider response");
    let tested = harness
        .app
        .post_json(
            "/api/admin/ai/test",
            &serde_json::json!({
                "provider":"openai",
                "model":"unsaved-test-model",
                "api_key":"one-time-test-key",
                "base_url":"",
                "temperature":0.3
            }),
            &headers,
        )
        .await;
    assert_eq!(tested.status(), StatusCode::OK);
    let tested: Value = serde_json::from_slice(tested.body()).expect("test result");
    assert_eq!(tested["ok"], true);
    assert_eq!(tested["provider"], "openai");
    assert_eq!(tested["model"], "unsaved-test-model");
    assert_eq!(tested["reply"], "OK");

    let config = harness
        .app
        .get("/api/admin/agent", &[("cookie", alice_cookie.as_str())])
        .await;
    assert_eq!(config.status(), StatusCode::OK);
    let config: Value = serde_json::from_slice(config.body()).expect("saved config");
    assert_eq!(config["provider"], "local");
    assert_eq!(config["key_configured"], false);

    let audit = harness
        .db
        .query_one(
            "SELECT meta_json FROM audit_logs WHERE action = 'admin.ai.connection_test' ORDER BY created_at DESC LIMIT 1",
            &[],
        )
        .await
        .expect("audit query")
        .expect("audit row")
        .text("meta_json")
        .expect("audit metadata");
    assert!(audit.contains("unsaved-test-model"));
    assert!(!audit.contains("one-time-test-key"));

    let bob_cookie = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let rejected = harness
        .app
        .post_json(
            "/api/admin/ai/test",
            &serde_json::json!({"provider":"local"}),
            &[("cookie", bob_cookie.as_str()), ("origin", ORIGIN)],
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "provider failure test requires a queued job and persisted error assertions"
)]
async fn queued_provider_failure_is_visible_and_never_uses_local_summary() {
    let harness = support::setup().await;
    set_provider_config(&harness, Provider::OpenAi, "gpt-4o-mini", "test-key", 0, 64).await;
    harness
        .http
        .push_response(HttpResponse {
            status: 401,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: Bytes::from_static(br#"{"error":{"message":"invalid API key test-key"}}"#),
        })
        .expect("queue provider error");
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
    let body: Value = serde_json::from_slice(response.body()).expect("queued response");
    let job_id = body["job_id"].as_str().expect("agent job ID");
    let processed = process_queued_job(
        harness.db.as_ref(),
        job_id,
        1_764_690_001,
        None,
        harness.http.as_ref(),
        &harness.secret_key,
    )
    .await
    .expect("process failed provider job");
    assert!(!processed);

    let job = harness
        .db
        .query_one(
            "SELECT status, progress, result FROM agent_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await
        .expect("job query")
        .expect("job row");
    assert_eq!(job.text("status").unwrap_or_default(), "failed");
    let error = job.opt_text("result").ok().flatten().unwrap_or_default();
    assert!(error.contains("OpenAI error 401"));
    assert!(error.contains("invalid API key"));
    assert!(!error.contains("test-key"));

    let visible = harness
        .app
        .get(
            &format!("/api/agent/jobs/{job_id}"),
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(visible.status(), StatusCode::OK);
    let visible: Value = serde_json::from_slice(visible.body()).expect("job status response");
    assert_eq!(visible["status"], "failed");
    assert_eq!(visible["error"], error);
    let usage = harness
        .db
        .query_one(
            "SELECT COUNT(*) AS count FROM ai_usage WHERE request_type = 'agent-job'",
            &[],
        )
        .await
        .expect("usage query")
        .expect("usage row");
    assert_eq!(usage.i64("count").unwrap_or_default(), 0);
}
