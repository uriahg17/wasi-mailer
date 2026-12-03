#![allow(missing_docs)]
#![expect(
    clippy::expect_used,
    reason = "test fixtures and setup helpers must be valid"
)]

use bytes::Bytes;
use http::{Method, StatusCode};
use serde_json::Value;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::http_client::HttpResponse;
use wasi_forge::testing::TestApp;
use wasi_mailer::agent::Provider;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

const ORIGIN: &str = "http://localhost:8787";
const ANTHROPIC_OK: &str = r#"{"content":[{"type":"text","text":"Mock reply"}],"usage":{"input_tokens":10,"output_tokens":2}}"#;
const OPENAI_OK: &str = r#"{"choices":[{"message":{"content":"Mock reply"}}],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#;
const GEMINI_OK: &str = r#"{"candidates":[{"content":{"parts":[{"text":"Mock reply"}]}}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#;

async fn login(app: &TestApp, email: &str) -> String {
    support::login(app, email).await
}

async fn set_provider(harness: &support::Harness, provider: Provider) {
    let model = match &provider {
        Provider::Anthropic | Provider::AnthropicCompatible => "claude-3-5-sonnet-latest",
        Provider::OpenAi => "gpt-4o-mini",
        Provider::OpenAiCompatible => "openai-mock",
        Provider::Gemini => "gemini-1.5-flash",
        Provider::WorkersAi => "@cf/meta/llama-3.1-8b-instruct",
        Provider::Local => "local-deterministic",
    };
    let base_url = if matches!(
        &provider,
        Provider::OpenAiCompatible | Provider::AnthropicCompatible
    ) {
        "https://mock.example.test/v1"
    } else {
        ""
    };
    let encrypted = wasi_mailer::secret_box::encrypt(&harness.secret_key, "attachment-test-key")
        .expect("encrypt provider key");
    let value = serde_json::json!({
        "provider":provider,
        "model":model,
        "api_key_encrypted":encrypted,
        "base_url":base_url,
        "temperature":0.2,
        "max_tokens":128,
        "monthly_token_budget":0,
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
        .expect("store provider configuration");
}

fn mock_response(body: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Bytes::from(body.to_owned()),
    }
}

fn png_bytes() -> Vec<u8> {
    use base64::Engine;

    base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/2x8AAAAASUVORK5CYII=")
        .expect("decode minimal PNG")
}

async fn upload_file(
    app: &TestApp,
    cookie: &str,
    filename: &str,
    content_type: &str,
    bytes: Bytes,
) -> wasi_forge::response::Response {
    app.request(
        Method::POST,
        &format!("/api/ai/uploads?filename={filename}"),
        &[
            ("cookie", cookie),
            ("origin", ORIGIN),
            ("content-type", content_type),
        ],
        bytes,
    )
    .await
}

fn response_json(response: &wasi_forge::response::Response) -> Value {
    serde_json::from_slice(response.body()).expect("JSON response")
}

async fn add_mail_attachment(
    harness: &support::Harness,
    mailbox_id: &str,
    id: &str,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> String {
    let existing_message = harness
        .db
        .query_one(
            "SELECT id FROM messages WHERE mailbox_id = ? ORDER BY received_at DESC LIMIT 1",
            &[SqlValue::from(mailbox_id)],
        )
        .await
        .expect("source message query");
    let message_id = if let Some(row) = existing_message {
        row.text("id").expect("source message ID")
    } else {
        let message_id = format!("msg_{id}");
        let folder_id = format!("fld_{mailbox_id}_inbox");
        let thread_id = format!("thr_{id}");
        harness
            .db
            .execute(
                "INSERT INTO messages
                 (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name,
                  sender_address, recipient_addresses, subject, snippet, body_text,
                  is_read, is_starred, received_at)
                 VALUES (?, ?, ?, ?, ?, 'Test sender', 'sender@example.test',
                         'recipient@example.test', ?, 'Attachment fixture', 'Attachment fixture',
                         0, 0, ?)",
                &[
                    SqlValue::from(message_id.as_str()),
                    SqlValue::from(mailbox_id),
                    SqlValue::from(folder_id.as_str()),
                    SqlValue::from(thread_id.as_str()),
                    SqlValue::from(format!("<{id}@example.test>")),
                    SqlValue::from(filename),
                    SqlValue::from(1_764_690_000_i64),
                ],
            )
            .await
            .expect("insert source message");
        message_id
    };
    let storage_key = format!("test-mail-attachments/{id}");
    harness
        .state
        .store
        .put(
            &storage_key,
            Bytes::copy_from_slice(bytes),
            Some(content_type),
        )
        .await
        .expect("store source attachment");
    harness
        .db
        .execute(
            "INSERT INTO attachments
             (id, message_id, mailbox_id, filename, content_type, size_bytes, storage_key, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(message_id.as_str()),
                SqlValue::from(mailbox_id),
                SqlValue::from(filename),
                SqlValue::from(content_type),
                SqlValue::from(i64::try_from(bytes.len()).expect("attachment size")),
                SqlValue::from(storage_key.as_str()),
                SqlValue::from(1_764_690_000_i64),
            ],
        )
        .await
        .expect("insert source attachment");
    message_id
}

#[tokio::test]
async fn png_upload_chat_history_and_download_are_scoped() {
    let harness = support::setup().await;
    let alice_cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob_cookie = login(&harness.app, DEMO_BOB_EMAIL).await;
    let headers = [("cookie", alice_cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Anthropic).await;
    for _ in 0..2 {
        harness
            .http
            .push_response(mock_response(ANTHROPIC_OK))
            .expect("queue Anthropic reply");
    }

    let png = png_bytes();
    let uploaded = upload_file(
        &harness.app,
        &alice_cookie,
        "photo.png",
        "text/plain",
        Bytes::copy_from_slice(&png),
    )
    .await;
    assert_eq!(uploaded.status(), StatusCode::OK);
    let uploaded_json = response_json(&uploaded);
    assert_eq!(uploaded_json["kind"], "upload");
    assert_eq!(uploaded_json["content_type"], "image/png");
    let attachment_id = uploaded_json["id"].as_str().expect("upload ID");

    let first = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"What is in this image?",
                "attachments":[{"kind":"upload","id":attachment_id}]
            }),
            &headers,
        )
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_json = response_json(&first);
    let conversation_id = first_json["conversation_id"]
        .as_str()
        .expect("conversation ID");
    assert_eq!(first_json["attachments"][0]["id"], attachment_id);
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests");
    let first_request: Value =
        serde_json::from_slice(&requests[0].body).expect("first provider request");
    let user_content = first_request["messages"]
        .as_array()
        .expect("Anthropic messages")
        .last()
        .expect("current user message")["content"]
        .as_array()
        .expect("attachment content");
    use base64::Engine;
    assert_eq!(user_content[0]["type"], "image");
    assert_eq!(user_content[0]["source"]["media_type"], "image/png");
    assert_eq!(
        user_content[0]["source"]["data"],
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    assert_eq!(user_content[1]["type"], "text");
    assert_eq!(user_content[1]["text"], "What is in this image?");

    let conversation = harness
        .app
        .get(
            &format!("/api/agent/conversations/{conversation_id}"),
            &headers,
        )
        .await;
    assert_eq!(conversation.status(), StatusCode::OK);
    let conversation_json = response_json(&conversation);
    assert_eq!(
        conversation_json["messages"][0]["attachments"][0]["filename"],
        "photo.png"
    );
    assert_eq!(
        conversation_json["messages"][0]["attachments"][0]["url"],
        format!("/api/ai/attachments/{attachment_id}")
    );

    let owner_download = harness
        .app
        .get(
            &format!("/api/ai/attachments/{attachment_id}"),
            &[("cookie", alice_cookie.as_str())],
        )
        .await;
    assert_eq!(owner_download.status(), StatusCode::OK);
    assert_eq!(owner_download.body().as_ref(), png.as_slice());
    let other_user_download = harness
        .app
        .get(
            &format!("/api/ai/attachments/{attachment_id}"),
            &[("cookie", bob_cookie.as_str())],
        )
        .await;
    assert_eq!(other_user_download.status(), StatusCode::NOT_FOUND);

    let second = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "conversation_id":conversation_id,
                "prompt":"Describe the image again."
            }),
            &headers,
        )
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let requests = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests");
    let second_request: Value =
        serde_json::from_slice(&requests[1].body).expect("second provider request");
    let messages = second_request["messages"]
        .as_array()
        .expect("history messages");
    assert!(messages.iter().any(|message| {
        message["content"]
            .as_str()
            .is_some_and(|content| content.contains("[Attached earlier: photo.png]"))
    }));
    assert!(
        !String::from_utf8_lossy(&requests[1].body)
            .contains(&base64::engine::general_purpose::STANDARD.encode(&png))
    );

    let reused = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "conversation_id":conversation_id,
                "prompt":"Reuse this upload",
                "attachments":[{"kind":"upload","id":attachment_id}]
            }),
            &headers,
        )
        .await;
    assert_eq!(reused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn provider_failure_unlinks_uploads_for_retry() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Anthropic).await;
    let upload = upload_file(
        &harness.app,
        &cookie,
        "retry.png",
        "image/png",
        Bytes::from(png_bytes()),
    )
    .await;
    assert_eq!(upload.status(), StatusCode::OK);
    let upload_id = response_json(&upload)["id"]
        .as_str()
        .expect("upload ID")
        .to_owned();
    harness
        .http
        .push_response(HttpResponse {
            status: 400,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: Bytes::from_static(br#"{"error":{"message":"invalid image"}}"#),
        })
        .expect("queue provider failure");
    let failed = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Describe this",
                "attachments":[{"kind":"upload","id":upload_id}]
            }),
            &headers,
        )
        .await;
    assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
    let unlinked = harness
        .db
        .query_one(
            "SELECT message_id, conversation_id FROM agent_chat_attachments WHERE id = ?",
            &[SqlValue::from(upload_id.as_str())],
        )
        .await
        .expect("unlinked upload query")
        .expect("unlinked upload row");
    assert_eq!(unlinked.opt_text("message_id").expect("message ID"), None);
    assert_eq!(
        unlinked
            .opt_text("conversation_id")
            .expect("conversation ID"),
        None
    );

    harness
        .http
        .push_response(mock_response(ANTHROPIC_OK))
        .expect("queue retry response");
    let retried = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Describe this",
                "attachments":[{"kind":"upload","id":upload_id}]
            }),
            &headers,
        )
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
}

#[tokio::test]
async fn uploads_and_chat_refs_reject_invalid_or_foreign_inputs() {
    let harness = support::setup().await;
    let alice_cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob_cookie = login(&harness.app, DEMO_BOB_EMAIL).await;
    let alice_headers = [("cookie", alice_cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Anthropic).await;

    let fake_png = upload_file(
        &harness.app,
        &alice_cookie,
        "fake.png",
        "image/png",
        Bytes::from_static(b"plain text, not a PNG"),
    )
    .await;
    assert_eq!(fake_png.status(), StatusCode::BAD_REQUEST);

    let mut large_png = vec![0_u8; 5 * 1024 * 1024 + 1];
    large_png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let large_image = upload_file(
        &harness.app,
        &alice_cookie,
        "large.png",
        "image/png",
        Bytes::from(large_png),
    )
    .await;
    assert_eq!(large_image.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let blocked = upload_file(
        &harness.app,
        &alice_cookie,
        "program.exe",
        "application/octet-stream",
        Bytes::from_static(b"anything"),
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

    let empty = upload_file(
        &harness.app,
        &alice_cookie,
        "empty.txt",
        "text/plain",
        Bytes::new(),
    )
    .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

    let invalid_utf8 = upload_file(
        &harness.app,
        &alice_cookie,
        "invalid.txt",
        "text/plain",
        Bytes::from_static(&[0xff, 0xfe]),
    )
    .await;
    assert_eq!(invalid_utf8.status(), StatusCode::BAD_REQUEST);

    let text_upload = upload_file(
        &harness.app,
        &alice_cookie,
        "notes.txt",
        "application/octet-stream",
        Bytes::from_static(b"valid UTF-8 note"),
    )
    .await;
    assert_eq!(text_upload.status(), StatusCode::OK);
    let text_upload = response_json(&text_upload);
    assert_eq!(text_upload["content_type"], "text/plain");
    let text_id = text_upload["id"].as_str().expect("text upload ID");
    let text_key = harness
        .db
        .query_one(
            "SELECT storage_key FROM agent_chat_attachments WHERE id = ?",
            &[SqlValue::from(text_id)],
        )
        .await
        .expect("text upload query")
        .expect("text upload row")
        .text("storage_key")
        .expect("storage key");
    let foreign_delete = harness
        .app
        .delete(
            &format!("/api/ai/uploads/{text_id}"),
            &[("cookie", bob_cookie.as_str()), ("origin", ORIGIN)],
        )
        .await;
    assert_eq!(foreign_delete.status(), StatusCode::NOT_FOUND);
    let owner_delete = harness
        .app
        .delete(
            &format!("/api/ai/uploads/{text_id}"),
            &[("cookie", alice_cookie.as_str()), ("origin", ORIGIN)],
        )
        .await;
    assert_eq!(owner_delete.status(), StatusCode::OK);
    assert!(
        harness
            .state
            .store
            .get(&text_key)
            .await
            .expect("check deleted upload")
            .is_none()
    );

    let long_name = format!("{}.txt", "n".repeat(252));
    let too_long = upload_file(
        &harness.app,
        &alice_cookie,
        &long_name,
        "text/plain",
        Bytes::from_static(b"small"),
    )
    .await;
    assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);

    let six_quotes = (0..6)
        .map(|_| serde_json::json!({"kind":"quote","text":"quote"}))
        .collect::<Vec<_>>();
    let too_many = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Review these",
                "attachments":six_quotes
            }),
            &alice_headers,
        )
        .await;
    assert_eq!(too_many.status(), StatusCode::BAD_REQUEST);

    let foreign_upload = upload_file(
        &harness.app,
        &bob_cookie,
        "bob.png",
        "image/png",
        Bytes::from(png_bytes()),
    )
    .await;
    assert_eq!(foreign_upload.status(), StatusCode::OK);
    let foreign_id = response_json(&foreign_upload)["id"]
        .as_str()
        .expect("Bob upload ID")
        .to_owned();
    let foreign_ref = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Read Bob's upload",
                "attachments":[{"kind":"upload","id":foreign_id}]
            }),
            &alice_headers,
        )
        .await;
    assert_eq!(foreign_ref.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn mail_attachment_scope_and_provider_payloads_are_preserved() {
    let harness = support::setup().await;
    let alice_cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", alice_cookie.as_str()), ("origin", ORIGIN)];
    let pdf = b"%PDF-1.7\nsample attachment bytes";
    add_mail_attachment(
        &harness,
        "mb_alice",
        "att_ai_alice_pdf",
        "report.pdf",
        "application/pdf",
        pdf,
    )
    .await;
    add_mail_attachment(
        &harness,
        "mb_bob",
        "att_ai_bob_pdf",
        "private.pdf",
        "application/pdf",
        pdf,
    )
    .await;
    let foreign = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Read this",
                "attachments":[{"kind":"mail_attachment","id":"att_ai_bob_pdf"}]
            }),
            &headers,
        )
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    use base64::Engine;
    let encoded_pdf = base64::engine::general_purpose::STANDARD.encode(pdf);
    for provider in [
        Provider::Anthropic,
        Provider::AnthropicCompatible,
        Provider::OpenAi,
        Provider::OpenAiCompatible,
        Provider::Gemini,
    ] {
        set_provider(&harness, provider.clone()).await;
        let response_body = match &provider {
            Provider::Anthropic | Provider::AnthropicCompatible => ANTHROPIC_OK,
            Provider::OpenAi | Provider::OpenAiCompatible => OPENAI_OK,
            Provider::Gemini => GEMINI_OK,
            _ => unreachable!("only mockable providers are listed"),
        };
        harness
            .http
            .push_response(mock_response(response_body))
            .expect("queue provider reply");
        let response = harness
            .app
            .post_json(
                "/api/ai/chat",
                &serde_json::json!({
                    "mailbox_id":"mb_alice",
                    "prompt":"Review this PDF",
                    "attachments":[{"kind":"mail_attachment","id":"att_ai_alice_pdf"}]
                }),
                &headers,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let requests = harness
            .http
            .recorded_requests()
            .expect("recorded provider requests");
        let body: Value = serde_json::from_slice(&requests.last().expect("provider request").body)
            .expect("provider request JSON");
        match &provider {
            Provider::Anthropic | Provider::AnthropicCompatible => {
                let parts = body["messages"]
                    .as_array()
                    .expect("Anthropic messages")
                    .last()
                    .expect("current user message")["content"]
                    .as_array()
                    .expect("Anthropic content");
                assert_eq!(parts[0]["type"], "document");
                assert_eq!(parts[0]["source"]["media_type"], "application/pdf");
                assert_eq!(parts[0]["source"]["data"], encoded_pdf);
                assert_eq!(parts[1]["text"], "Review this PDF");
            }
            Provider::OpenAi => {
                let parts = body["messages"]
                    .as_array()
                    .expect("OpenAI messages")
                    .last()
                    .expect("current user message")["content"]
                    .as_array()
                    .expect("OpenAI content");
                assert_eq!(parts[0]["type"], "file");
                assert_eq!(
                    parts[0]["file"]["file_data"],
                    format!("data:application/pdf;base64,{encoded_pdf}")
                );
            }
            Provider::OpenAiCompatible => {
                let parts = body["messages"]
                    .as_array()
                    .expect("compatible messages")
                    .last()
                    .expect("current user message")["content"]
                    .as_array()
                    .expect("compatible content");
                assert_eq!(parts[0]["type"], "text");
                assert!(
                    parts[0]["text"]
                        .as_str()
                        .expect("PDF note")
                        .contains("was not sent: this provider only accepts text and images")
                );
            }
            Provider::Gemini => {
                let parts = body["contents"]
                    .as_array()
                    .expect("Gemini contents")
                    .last()
                    .expect("current Gemini user message")["parts"]
                    .as_array()
                    .expect("Gemini parts");
                assert_eq!(parts[0]["inlineData"]["mimeType"], "application/pdf");
                assert_eq!(parts[0]["inlineData"]["data"], encoded_pdf);
                assert_eq!(parts[1]["text"], "Review this PDF");
            }
            _ => unreachable!("only mockable providers are listed"),
        }
    }
}

#[tokio::test]
async fn mail_text_attachment_normalizes_mime_parameters_for_anthropic() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Anthropic).await;
    add_mail_attachment(
        &harness,
        "mb_alice",
        "att_ai_alice_text_parameters",
        "agenda.txt",
        "text/plain; charset=utf-8",
        b"Discuss the rollout plan.",
    )
    .await;
    harness
        .http
        .push_response(mock_response(ANTHROPIC_OK))
        .expect("queue provider reply");
    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Summarize this note",
                "attachments":[{"kind":"mail_attachment","id":"att_ai_alice_text_parameters"}]
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let request = harness
        .http
        .recorded_requests()
        .expect("recorded provider requests")
        .pop()
        .expect("provider request");
    let body: Value = serde_json::from_slice(&request.body).expect("provider request JSON");
    let parts = body["messages"]
        .as_array()
        .expect("Anthropic messages")
        .last()
        .expect("current user message")["content"]
        .as_array()
        .expect("Anthropic content");
    assert_eq!(parts[0]["type"], "text");
    assert!(
        parts[0]["text"]
            .as_str()
            .expect("text block")
            .contains("Discuss the rollout plan.")
    );
    assert!(!parts.iter().any(|part| part["type"] == "image"));
    let stored = response_json(&response);
    assert_eq!(stored["attachments"][0]["content_type"], "text/plain");
}

#[tokio::test]
async fn quote_text_is_sent_and_limited() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Anthropic).await;
    harness
        .http
        .push_response(mock_response(ANTHROPIC_OK))
        .expect("queue provider reply");
    let quote = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"",
                "attachments":[{
                    "kind":"quote",
                    "text":"The customer needs the delivery before Friday.",
                    "source_message_id":"msg_alice_1",
                    "label":"Delivery schedule"
                }]
            }),
            &headers,
        )
        .await;
    assert_eq!(quote.status(), StatusCode::OK);
    assert_eq!(response_json(&quote)["attachments"][0]["kind"], "quote");
    let request: Value = serde_json::from_slice(
        &harness
            .http
            .recorded_requests()
            .expect("recorded request")
            .first()
            .expect("provider request")
            .body,
    )
    .expect("provider request JSON");
    let parts = request["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("current user")
        .get("content")
        .and_then(Value::as_array)
        .expect("quote content");
    assert!(
        parts[0]["text"]
            .as_str()
            .expect("quote block")
            .contains("<attachment name=\"Quoted from \"Delivery schedule\"\">")
    );
    assert!(
        parts[0]["text"]
            .as_str()
            .expect("quote block")
            .contains("The customer needs the delivery before Friday.")
    );
    assert_eq!(parts[1]["text"], "Please review the attached.");

    let too_long = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Review",
                "attachments":[{"kind":"quote","text":"q".repeat(20_001)}]
            }),
            &headers,
        )
        .await;
    assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn local_provider_inlines_text_and_marks_binary_attachments_unsupported() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    set_provider(&harness, Provider::Local).await;
    let png = upload_file(
        &harness.app,
        &cookie,
        "private.png",
        "image/png",
        Bytes::from_static(b"\x89PNG\r\n\x1a\n"),
    )
    .await;
    assert_eq!(png.status(), StatusCode::OK);
    let text = upload_file(
        &harness.app,
        &cookie,
        "instructions.txt",
        "text/plain",
        Bytes::from_static(b"Keep the summary concise."),
    )
    .await;
    assert_eq!(text.status(), StatusCode::OK);
    let png_body = response_json(&png);
    let text_body = response_json(&text);
    let png_id = png_body["id"].as_str().expect("PNG upload ID");
    let text_id = text_body["id"].as_str().expect("text upload ID");
    let response = harness
        .app
        .post_json(
            "/api/ai/chat",
            &serde_json::json!({
                "mailbox_id":"mb_alice",
                "prompt":"Review these files",
                "attachments":[
                    {"kind":"upload","id":png_id},
                    {"kind":"upload","id":text_id}
                ]
            }),
            &headers,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response_body = response_json(&response);
    let reply = response_body["reply"].as_str().expect("local reply");
    assert!(reply.contains("[Attachment image/png not supported by this provider]"));
    assert!(reply.contains("<attachment name=\"instructions.txt\">"));
    assert!(reply.contains("Keep the summary concise."));
    assert!(
        harness
            .http
            .recorded_requests()
            .expect("provider requests")
            .is_empty()
    );
}

#[tokio::test]
async fn attachment_search_scopes_results_and_escapes_like_wildcards() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let current_message = "msg_alice_1";
    let _source_message_id = add_mail_attachment(
        &harness,
        "mb_alice",
        "att_search_percent",
        "literal%name.pdf",
        "application/pdf",
        b"%PDF-search",
    )
    .await;
    let other_alice_message = harness
        .db
        .query_one(
            "SELECT id FROM messages WHERE mailbox_id = 'mb_alice' AND id <> ? ORDER BY received_at DESC LIMIT 1",
            &[SqlValue::from(current_message)],
        )
        .await
        .expect("second Alice message query")
        .expect("second Alice message")
        .text("id")
        .expect("second Alice message ID");
    let wildcard_key = "test-search/wildcard";
    harness
        .state
        .store
        .put(
            wildcard_key,
            Bytes::from_static(b"%PDF"),
            Some("application/pdf"),
        )
        .await
        .expect("store wildcard fixture");
    let bob_message_id = add_mail_attachment(
        &harness,
        "mb_bob",
        "att_search_bob_setup",
        "setup.pdf",
        "application/pdf",
        b"%PDF-setup",
    )
    .await;
    for (id, filename, mailbox, message_id) in [
        (
            "att_search_percent_wildcard",
            "literalXname.pdf",
            "mb_alice",
            other_alice_message.as_str(),
        ),
        (
            "att_search_bob_percent",
            "private%name.pdf",
            "mb_bob",
            bob_message_id.as_str(),
        ),
        (
            "att_search_underscore",
            "line_item.pdf",
            "mb_alice",
            other_alice_message.as_str(),
        ),
        (
            "att_search_underscore_wildcard",
            "lineXitem.pdf",
            "mb_alice",
            other_alice_message.as_str(),
        ),
    ] {
        harness
            .db
            .execute(
                "INSERT INTO attachments
                 (id, message_id, mailbox_id, filename, content_type, size_bytes, storage_key, created_at)
                 VALUES (?, ?, ?, ?, 'application/pdf', 4, ?, ?)",
                &[
                    SqlValue::from(id),
                    SqlValue::from(message_id),
                    SqlValue::from(mailbox),
                    SqlValue::from(filename),
                    SqlValue::from(wildcard_key),
                    SqlValue::from(1_764_690_000_i64),
                ],
            )
            .await
            .expect("insert search fixture");
    }
    let percent = harness
        .app
        .get(
            &format!("/api/ai/attachment-search?q=%25&message_id={current_message}"),
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(percent.status(), StatusCode::OK);
    let percent_results = response_json(&percent)["attachments"]
        .as_array()
        .expect("search results")
        .clone();
    assert_eq!(percent_results[0]["id"], "att_alice_1");
    assert!(
        percent_results
            .iter()
            .any(|item| item["id"] == "att_search_percent")
    );
    assert!(
        !percent_results
            .iter()
            .any(|item| item["id"] == "att_search_percent_wildcard")
    );
    assert!(
        !percent_results
            .iter()
            .any(|item| item["id"] == "att_search_bob_percent")
    );

    let underscore = harness
        .app
        .get(
            &format!("/api/ai/attachment-search?q=_&message_id={current_message}"),
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(underscore.status(), StatusCode::OK);
    let underscore_body = response_json(&underscore);
    let underscore_results = underscore_body["attachments"]
        .as_array()
        .expect("underscore results");
    assert!(
        underscore_results
            .iter()
            .any(|item| item["id"] == "att_search_underscore")
    );
    assert!(
        !underscore_results
            .iter()
            .any(|item| item["id"] == "att_search_underscore_wildcard")
    );
}

#[tokio::test]
async fn upload_route_has_larger_body_limit_than_other_routes() {
    let harness = support::setup().await;
    let cookie = login(&harness.app, DEMO_ALICE_EMAIL).await;
    let mut large_png = vec![0_u8; 6 * 1024 * 1024];
    large_png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let upload = upload_file(
        &harness.app,
        &cookie,
        "route-limit.png",
        "image/png",
        Bytes::from(large_png),
    )
    .await;
    assert_eq!(upload.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = String::from_utf8_lossy(upload.body());
    assert!(
        body.contains("5242880"),
        "the type-specific 5 MiB image limit should handle this 6 MiB upload, got: {body}"
    );

    let too_large_elsewhere = harness
        .app
        .request(
            Method::POST,
            "/api/ai/chat",
            &[("cookie", cookie.as_str()), ("origin", ORIGIN)],
            Bytes::from(vec![b'x'; 3 * 1024 * 1024]),
        )
        .await;
    assert_eq!(too_large_elsewhere.status(), StatusCode::PAYLOAD_TOO_LARGE);
}
