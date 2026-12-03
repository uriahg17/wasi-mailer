//! Provider adapters and response parsing for the mailbox assistant.

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest};
use wasi_forge::realtime::{EventPublisher, RealtimeEvent};
use wasi_forge::storage::ObjectStore;

use crate::access::{MailboxPermission, MailboxScope, resolve_mailbox_scope};
use crate::outbound::{DraftInput, save_draft};
use crate::pim::{CalendarEventInput, create_calendar_event};
use crate::repo::get_message_detail_with_options;
use crate::search::search_messages_scoped;
use wasi_forge::PageRequest;

/// Supported AI provider backends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    /// Deterministic local assistant that does not send data externally.
    #[default]
    Local,
    /// OpenAI Chat Completions API.
    #[serde(rename = "openai")]
    OpenAi,
    /// Anthropic Messages API.
    Anthropic,
    /// Google Gemini generateContent API.
    Gemini,
    /// Anthropic Messages API at a compatible endpoint.
    #[serde(rename = "anthropic-compatible")]
    AnthropicCompatible,
    /// Cloudflare Workers AI REST API.
    WorkersAi,
    /// Any OpenAI-compatible Chat Completions endpoint.
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
}

impl Provider {
    /// Default model used when the administrator leaves the model field blank.
    #[must_use]
    pub const fn default_model(&self) -> &'static str {
        match self {
            Self::Local => "local-deterministic",
            Self::OpenAi => "gpt-4o-mini",
            Self::Anthropic | Self::AnthropicCompatible => "claude-haiku-4-5",
            Self::Gemini => "gemini-2.5-flash",
            Self::WorkersAi => "@cf/meta/llama-3.1-8b-instruct",
            Self::OpenAiCompatible => "default",
        }
    }

    const fn display_name(&self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
            Self::AnthropicCompatible => "Anthropic-compatible",
            Self::WorkersAi => "Workers AI",
            Self::OpenAiCompatible => "OpenAI-compatible",
        }
    }
}

/// Provider settings, including a decrypted key for internal request construction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Provider identifier.
    #[serde(default)]
    pub provider: Provider,
    /// Provider model identifier.
    #[serde(default)]
    pub model: String,
    /// Decrypted provider API key. Never serialize this into an API response.
    #[serde(default)]
    pub api_key: String,
    /// OpenAI-compatible endpoint base URL.
    #[serde(default)]
    pub base_url: String,
    /// Cloudflare account ID for native REST calls.
    #[serde(default)]
    pub account_id: String,
    /// Sampling temperature.
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    /// Maximum generated tokens.
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Monthly token budget, where zero means unlimited.
    #[serde(default)]
    pub monthly_token_budget: u64,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            provider: Provider::Local,
            model: String::new(),
            api_key: String::new(),
            base_url: String::new(),
            account_id: String::new(),
            temperature: default_temperature(),
            max_tokens: default_max_tokens(),
            monthly_token_budget: 0,
        }
    }
}

fn default_temperature() -> f32 {
    0.2
}

fn default_max_tokens() -> u32 {
    1024
}

/// Provider-neutral conversation message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Provider role (`system`, `user`, `assistant`, or `tool`).
    pub role: String,
    /// Message text.
    pub content: String,
    /// Attachments sent with this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachment>,
    /// Normalized assistant tool calls, if this message requests tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// Tool call identifier for a tool result message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// Provider-neutral image, PDF, or text attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatAttachment {
    /// Base64-encoded image data.
    Image {
        /// MIME type of the image.
        media_type: String,
        /// Base64-encoded image bytes.
        data_base64: String,
    },
    /// Base64-encoded PDF data.
    Pdf {
        /// Original filename.
        filename: String,
        /// Base64-encoded PDF bytes.
        data_base64: String,
    },
    /// UTF-8 text content.
    Text {
        /// Attachment label.
        label: String,
        /// Text body.
        text: String,
    },
}

/// A tool invocation returned by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// JSON arguments supplied by the provider.
    pub arguments: serde_json::Value,
}

/// Normalized provider completion and token usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Assistant text, if any.
    pub text: String,
    /// Requested tool calls.
    pub tool_calls: Vec<ToolCall>,
    /// Provider-reported input token count.
    pub input_tokens: u64,
    /// Provider-reported output token count.
    pub output_tokens: u64,
}

/// A safe provider failure, retaining an upstream HTTP status when available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailure {
    /// HTTP status returned by the provider, if a response was received.
    pub status: Option<u16>,
    /// User-displayable error message with credentials redacted.
    pub message: String,
}

/// Builds and sends a provider request; local mode deliberately avoids HTTP.
pub async fn complete(
    client: &dyn HttpClient,
    config: &ProviderConfig,
    messages: &[ChatMessage],
    tools: &[serde_json::Value],
) -> Result<Completion> {
    complete_detailed(client, config, messages, tools)
        .await
        .map_err(|failure| ForgeError::BadRequest(failure.message))
}

/// Builds and sends a provider request while preserving an upstream status.
pub async fn complete_detailed(
    client: &dyn HttpClient,
    config: &ProviderConfig,
    messages: &[ChatMessage],
    tools: &[serde_json::Value],
) -> std::result::Result<Completion, ProviderFailure> {
    if config.provider == Provider::Local {
        let prompt = messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(|message| {
                let mut prompt = message.content.clone();
                for attachment in &message.attachments {
                    let text = match attachment {
                        ChatAttachment::Text { label, text } => {
                            format!("<attachment name=\"{label}\">\n{text}\n</attachment>")
                        }
                        ChatAttachment::Image { .. } => {
                            "[Image attachment not supported by this provider]".to_owned()
                        }
                        ChatAttachment::Pdf { filename, .. } => {
                            format!("[Attachment {filename} not supported by this provider]")
                        }
                    };
                    if !prompt.is_empty() {
                        prompt.push_str("\n\n");
                    }
                    prompt.push_str(&text);
                }
                prompt
            })
            .unwrap_or_default();
        return Ok(Completion {
            text: format!(
                "I can help with your mailbox. I received: {}",
                prompt.trim()
            ),
            tool_calls: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
        });
    }

    let (url, headers, body) =
        build_request(config, messages, tools).map_err(|error| ProviderFailure {
            status: None,
            message: provider_error_message(&error),
        })?;
    let response = client
        .send(HttpRequest {
            method: "POST".to_owned(),
            url,
            headers,
            body: Bytes::from(body),
        })
        .await
        .map_err(|error| ProviderFailure {
            status: None,
            message: format!(
                "{} request failed: {}",
                config.provider.display_name(),
                provider_error_message(&error)
            ),
        })?;
    if !(200..300).contains(&response.status) {
        let detail = provider_error_detail(&response.body, &config.api_key);
        return Err(ProviderFailure {
            status: Some(response.status),
            message: format!(
                "{} error {}: {}",
                config.provider.display_name(),
                response.status,
                detail
            ),
        });
    }
    let payload: serde_json::Value =
        serde_json::from_slice(&response.body).map_err(|_| ProviderFailure {
            status: Some(response.status),
            message: format!(
                "{} error: provider returned invalid JSON",
                config.provider.display_name()
            ),
        })?;
    parse_response(&config.provider, &payload).map_err(|error| ProviderFailure {
        status: Some(response.status),
        message: format!(
            "{} error: {}",
            config.provider.display_name(),
            provider_error_message(&error)
        ),
    })
}

fn provider_error_message(error: &ForgeError) -> String {
    match error {
        ForgeError::BadRequest(message) => message.clone(),
        ForgeError::Internal(_) => "network request failed".to_owned(),
        error => error.public_message(),
    }
}

fn provider_error_detail(body: &[u8], api_key: &str) -> String {
    let value = serde_json::from_slice::<serde_json::Value>(body).ok();
    let detail = value
        .as_ref()
        .and_then(|value| {
            value["error"]["message"]
                .as_str()
                .or_else(|| value["message"].as_str())
                .or_else(|| value["error"].as_str())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    let redacted = if api_key.is_empty() {
        detail
    } else {
        detail.replace(api_key, "[redacted]")
    };
    let normalized = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated = normalized.chars().take(300).collect::<String>();
    if truncated.is_empty() {
        "provider rejected the request".to_owned()
    } else {
        truncated
    }
}

/// Uses the Cloudflare AI binding when available for a Workers AI configuration.
#[cfg(feature = "workers")]
pub async fn complete_with_binding(
    ai: &worker::Ai,
    config: &ProviderConfig,
    messages: &[ChatMessage],
    tools: &[serde_json::Value],
) -> Result<Completion> {
    let model = if config.model.trim().is_empty() {
        config.provider.default_model()
    } else {
        config.model.trim()
    };
    let input = serde_json::json!({
        "messages": openai_messages(messages, &Provider::WorkersAi),
        "temperature": config.temperature,
        "max_tokens": config.max_tokens,
        "tools": tools,
    });
    let payload: serde_json::Value = ai
        .run(model, input)
        .await
        .map_err(|error| ForgeError::Internal(format!("Workers AI binding failed: {error}")))?;
    parse_response(&Provider::WorkersAi, &payload)
}

fn openai_messages(messages: &[ChatMessage], provider: &Provider) -> Vec<serde_json::Value> {
    messages
        .iter()
        .map(|message| {
            let mut value = serde_json::json!({"role":message.role});
            if message.attachments.is_empty() {
                value["content"] = serde_json::Value::String(message.content.clone());
            } else {
                let mut parts = Vec::new();
                for attachment in &message.attachments {
                    match attachment {
                        ChatAttachment::Image {
                            media_type,
                            data_base64,
                        } if provider != &Provider::WorkersAi => {
                            parts.push(serde_json::json!({
                                "type":"image_url",
                                "image_url":{"url":format!("data:{media_type};base64,{data_base64}")}
                            }));
                        }
                        ChatAttachment::Image { .. } => {
                            parts.push(serde_json::json!({
                                "type":"text",
                                "text":"[Image attachment not supported by this provider]"
                            }));
                        }
                        ChatAttachment::Pdf {
                            filename,
                            data_base64,
                        } if provider == &Provider::OpenAi => {
                            parts.push(serde_json::json!({
                                "type":"file",
                                "file":{"filename":filename,"file_data":format!("data:application/pdf;base64,{data_base64}")}
                            }));
                        }
                        ChatAttachment::Pdf { filename, .. } => {
                            parts.push(serde_json::json!({
                                "type":"text",
                                "text":format!("[PDF attachment {filename} was not sent: this provider only accepts text and images]")
                            }));
                        }
                        ChatAttachment::Text { label, text } => {
                            parts.push(serde_json::json!({
                                "type":"text",
                                "text":format!("<attachment name=\"{label}\">\n{text}\n</attachment>")
                            }));
                        }
                    }
                }
                if !message.content.is_empty() {
                    parts.push(serde_json::json!({"type":"text","text":message.content}));
                }
                value["content"] = serde_json::Value::Array(parts);
            }
            if let Some(tool_calls) = message.tool_calls.as_ref() {
                value["tool_calls"] = serde_json::Value::Array(
                    tool_calls
                        .iter()
                        .map(|call| {
                            serde_json::json!({
                                "id":call.id,
                                "type":"function",
                                "function":{
                                    "name":call.name,
                                    "arguments":call.arguments.to_string(),
                                }
                            })
                        })
                        .collect(),
                );
            }
            if let Some(tool_call_id) = message.tool_call_id.as_ref() {
                value["tool_call_id"] = serde_json::Value::String(tool_call_id.clone());
            }
            value
        })
        .collect()
}

fn anthropic_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    let mut converted = Vec::<serde_json::Value>::new();
    for message in messages.iter().filter(|message| message.role != "system") {
        if let Some(tool_calls) = message.tool_calls.as_ref() {
            let mut content = Vec::new();
            if !message.content.is_empty() {
                content.push(serde_json::json!({"type":"text","text":message.content}));
            }
            content.extend(tool_calls.iter().map(|call| {
                serde_json::json!({
                    "type":"tool_use",
                    "id":call.id,
                    "name":call.name,
                    "input":call.arguments,
                })
            }));
            merge_anthropic_message(
                &mut converted,
                "assistant",
                serde_json::Value::Array(content),
            );
        } else if message.role == "tool" {
            let block = serde_json::json!({
                "type":"tool_result",
                "tool_use_id":message.tool_call_id.as_deref().unwrap_or_default(),
                "content":message.content,
            });
            merge_anthropic_message(
                &mut converted,
                "user",
                serde_json::Value::Array(vec![block]),
            );
        } else {
            let role = if message.role == "assistant" {
                "assistant"
            } else {
                "user"
            };
            if message.attachments.is_empty() {
                merge_anthropic_message(
                    &mut converted,
                    role,
                    serde_json::Value::String(message.content.clone()),
                );
            } else {
                let mut content = Vec::new();
                for attachment in &message.attachments {
                    match attachment {
                        ChatAttachment::Image {
                            media_type,
                            data_base64,
                        } => content.push(serde_json::json!({
                            "type":"image",
                            "source":{"type":"base64","media_type":media_type,"data":data_base64}
                        })),
                        ChatAttachment::Pdf {
                            data_base64, ..
                        } => content.push(serde_json::json!({
                            "type":"document",
                            "source":{"type":"base64","media_type":"application/pdf","data":data_base64}
                        })),
                        ChatAttachment::Text { label, text } => content.push(serde_json::json!({
                            "type":"text",
                            "text":format!("<attachment name=\"{label}\">\n{text}\n</attachment>")
                        })),
                    }
                }
                if !message.content.is_empty() {
                    content.push(serde_json::json!({"type":"text","text":message.content}));
                }
                merge_anthropic_message(&mut converted, role, serde_json::Value::Array(content));
            }
        }
    }
    converted
}

fn merge_anthropic_message(
    messages: &mut Vec<serde_json::Value>,
    role: &str,
    content: serde_json::Value,
) {
    if let Some(last) = messages.last_mut()
        && last["role"] == role
    {
        let existing = &mut last["content"];
        match (existing, content) {
            (serde_json::Value::String(existing), serde_json::Value::String(next)) => {
                existing.push_str("\n\n");
                existing.push_str(&next);
            }
            (serde_json::Value::Array(existing), serde_json::Value::Array(next)) => {
                existing.extend(next);
            }
            (serde_json::Value::Array(existing), serde_json::Value::String(next)) => {
                existing.push(serde_json::json!({"type":"text","text":next}));
            }
            (existing @ serde_json::Value::String(_), serde_json::Value::Array(next)) => {
                let text = existing.as_str().unwrap_or_default().to_owned();
                let mut merged = vec![serde_json::json!({"type":"text","text":text})];
                merged.extend(next);
                *existing = serde_json::Value::Array(merged);
            }
            (existing, next) => *existing = next,
        }
    } else {
        messages.push(serde_json::json!({"role":role,"content":content}));
    }
}

fn tool_arguments(value: &serde_json::Value) -> Result<serde_json::Value> {
    let arguments = match value {
        serde_json::Value::String(raw) => serde_json::from_str(raw).map_err(|_| {
            ForgeError::BadRequest("provider returned invalid tool arguments".to_owned())
        })?,
        serde_json::Value::Null => serde_json::json!({}),
        value => value.clone(),
    };
    if !arguments.is_object() {
        return Err(ForgeError::BadRequest(
            "provider tool arguments must be a JSON object".to_owned(),
        ));
    }
    Ok(arguments)
}

type ProviderRequest = (String, Vec<(String, String)>, String);

fn custom_provider_base_url(base: &str, provider_name: &str, required: bool) -> Result<String> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() && !required {
        return Ok(String::new());
    }
    let uri = base.parse::<http::Uri>().ok();
    let valid = uri.as_ref().is_some_and(|uri| {
        uri.host().is_some()
            && (uri.scheme_str() == Some("https")
                || (uri.scheme_str() == Some("http")
                    && uri
                        .host()
                        .is_some_and(|host| host.eq_ignore_ascii_case("localhost"))))
    });
    if !valid || base.contains('?') || base.contains('#') {
        let message = if provider_name == "OpenAI-compatible" {
            "OpenAI-compatible base URL must use HTTPS".to_owned()
        } else {
            format!("{provider_name} base URL must use HTTPS or localhost")
        };
        return Err(ForgeError::BadRequest(message));
    }
    Ok(base.to_owned())
}

/// Validates a provider's configured base URL using the request-time rules.
pub fn validate_base_url(provider: &Provider, base_url: &str) -> Result<()> {
    match provider {
        Provider::OpenAiCompatible => {
            custom_provider_base_url(base_url, "OpenAI-compatible", true)?;
        }
        Provider::AnthropicCompatible => {
            custom_provider_base_url(base_url, "Anthropic-compatible", true)?;
        }
        Provider::Gemini if !base_url.trim().is_empty() => {
            custom_provider_base_url(base_url, "Gemini", false)?;
        }
        _ => {}
    }
    Ok(())
}

fn versioned_endpoint(base: &str, version: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    let versioned_base = if base.ends_with(version) {
        base.to_owned()
    } else {
        format!("{base}{version}")
    };
    format!("{versioned_base}/{path}")
}

fn require_provider_key(config: &ProviderConfig) -> Result<()> {
    if config.api_key.trim().is_empty() {
        return Err(ForgeError::BadRequest(format!(
            "{} API key is not configured",
            config.provider.display_name()
        )));
    }
    Ok(())
}

fn build_request(
    config: &ProviderConfig,
    messages: &[ChatMessage],
    tools: &[serde_json::Value],
) -> Result<ProviderRequest> {
    let model = if config.model.trim().is_empty() {
        config.provider.default_model().to_owned()
    } else {
        config.model.trim().to_owned()
    };
    let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    match &config.provider {
        Provider::OpenAi | Provider::OpenAiCompatible => {
            require_provider_key(config)?;
            let url = if config.provider == Provider::OpenAi {
                "https://api.openai.com/v1/chat/completions".to_owned()
            } else {
                let base = custom_provider_base_url(&config.base_url, "OpenAI-compatible", true)?;
                versioned_endpoint(&base, "/v1", "chat/completions")
            };
            headers.push((
                "authorization".to_owned(),
                format!("Bearer {}", config.api_key),
            ));
            let mut value = serde_json::json!({
                "model": model,
                "messages": openai_messages(messages, &config.provider),
                "temperature": config.temperature,
                "max_tokens": config.max_tokens,
            });
            if !tools.is_empty() {
                value["tools"] = serde_json::Value::Array(tools.to_vec());
            }
            Ok((url, headers, value.to_string()))
        }
        Provider::Anthropic | Provider::AnthropicCompatible => {
            require_provider_key(config)?;
            headers.push(("x-api-key".to_owned(), config.api_key.clone()));
            headers.push(("anthropic-version".to_owned(), "2023-06-01".to_owned()));
            let system = messages
                .iter()
                .filter(|message| message.role == "system")
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let mut value = serde_json::json!({
                "model": model,
                "max_tokens": config.max_tokens,
                "temperature": config.temperature,
                "messages": anthropic_messages(messages),
            });
            if !system.is_empty() {
                value["system"] = serde_json::Value::String(system);
            }
            if !tools.is_empty() {
                value["tools"] = serde_json::Value::Array(
                    tools
                        .iter()
                        .map(|tool| {
                            serde_json::json!({
                                "name": tool["function"]["name"],
                                "description": tool["function"]["description"],
                                "input_schema": tool["function"]["parameters"],
                            })
                        })
                        .collect(),
                );
            }
            let url = if config.provider == Provider::Anthropic {
                "https://api.anthropic.com/v1/messages".to_owned()
            } else {
                let base =
                    custom_provider_base_url(&config.base_url, "Anthropic-compatible", true)?;
                versioned_endpoint(&base, "/v1", "messages")
            };
            Ok((url, headers, value.to_string()))
        }
        Provider::Gemini => {
            require_provider_key(config)?;
            let base = if config.base_url.trim().is_empty() {
                "https://generativelanguage.googleapis.com".to_owned()
            } else {
                custom_provider_base_url(&config.base_url, "Gemini", false)?
            };
            headers.push(("x-goog-api-key".to_owned(), config.api_key.clone()));
            let system = messages
                .iter()
                .filter(|message| message.role == "system")
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let contents = messages
                .iter()
                .filter(|message| message.role != "system")
                .map(|message| {
                    let role = if message.role == "assistant" {
                        "model"
                    } else {
                        "user"
                    };
                    let mut parts = Vec::new();
                    for attachment in &message.attachments {
                        match attachment {
                            ChatAttachment::Image {
                                media_type,
                                data_base64,
                            } => parts.push(serde_json::json!({
                                "inlineData":{"mimeType":media_type,"data":data_base64}
                            })),
                            ChatAttachment::Pdf {
                                data_base64, ..
                            } => parts.push(serde_json::json!({
                                "inlineData":{"mimeType":"application/pdf","data":data_base64}
                            })),
                            ChatAttachment::Text { label, text } => parts.push(serde_json::json!({
                                "text":format!("<attachment name=\"{label}\">\n{text}\n</attachment>")
                            })),
                        }
                    }
                    if !message.content.is_empty() {
                        parts.push(serde_json::json!({"text":message.content}));
                    }
                    if let Some(tool_calls) = message.tool_calls.as_ref() {
                        parts.extend(tool_calls.iter().map(|call| {
                            serde_json::json!({
                                "functionCall":{
                                    "name":call.name,
                                    "args":call.arguments
                                }
                            })
                        }));
                    }
                    if message.role == "tool" {
                        let response = serde_json::from_str::<serde_json::Value>(&message.content)
                            .unwrap_or_else(|_| serde_json::json!({"result":message.content}));
                        parts = vec![serde_json::json!({
                            "functionResponse":{
                                "name":message.tool_call_id.as_deref().unwrap_or("tool"),
                                "response":response
                            }
                        })];
                    }
                    serde_json::json!({"role":role,"parts":parts})
                })
                .collect::<Vec<_>>();
            let mut value = serde_json::json!({
                "systemInstruction":{"parts":[{"text":system}]},
                "contents":contents,
                "generationConfig":{
                    "temperature":config.temperature,
                    "maxOutputTokens":config.max_tokens
                }
            });
            if !tools.is_empty() {
                value["tools"] = serde_json::json!([{
                    "functionDeclarations": tools.iter().map(|tool| serde_json::json!({
                        "name":tool["function"]["name"],
                        "description":tool["function"]["description"],
                        "parameters":tool["function"]["parameters"]
                    })).collect::<Vec<_>>()
                }]);
            }
            Ok((
                format!("{base}/v1beta/models/{model}:generateContent"),
                headers,
                value.to_string(),
            ))
        }
        Provider::WorkersAi => {
            require_provider_key(config)?;
            if config.account_id.trim().is_empty() {
                return Err(ForgeError::BadRequest(
                    "Workers AI account ID is not configured".to_owned(),
                ));
            }
            headers.push((
                "authorization".to_owned(),
                format!("Bearer {}", config.api_key),
            ));
            let url = format!(
                "https://api.cloudflare.com/client/v4/accounts/{}/ai/run/{}",
                config.account_id.trim(),
                model
            );
            let value = serde_json::json!({
                "messages": openai_messages(messages, &Provider::WorkersAi),
                "temperature": config.temperature,
                "max_tokens": config.max_tokens,
                "tools": tools,
            });
            Ok((url, headers, value.to_string()))
        }
        Provider::Local => Err(ForgeError::BadRequest(
            "Local provider requires no request".to_owned(),
        )),
    }
}

/// Parses supported provider responses into one format.
pub fn parse_response(provider: &Provider, payload: &serde_json::Value) -> Result<Completion> {
    let (text, calls, input_tokens, output_tokens) = match provider {
        Provider::OpenAi | Provider::OpenAiCompatible => {
            let message = &payload["choices"][0]["message"];
            let calls = message["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|call| {
                    Ok(ToolCall {
                        id: call["id"].as_str().unwrap_or_default().to_owned(),
                        name: call["function"]["name"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        arguments: tool_arguments(&call["function"]["arguments"])?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            (
                message["content"].as_str().unwrap_or_default().to_owned(),
                calls,
                payload["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                payload["usage"]["completion_tokens"].as_u64().unwrap_or(0),
            )
        }
        Provider::Anthropic | Provider::AnthropicCompatible => {
            let content = payload["content"].as_array().cloned().unwrap_or_default();
            let text = content
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let calls = content
                .iter()
                .filter(|block| block["type"] == "tool_use")
                .map(|block| {
                    Ok(ToolCall {
                        id: block["id"].as_str().unwrap_or_default().to_owned(),
                        name: block["name"].as_str().unwrap_or_default().to_owned(),
                        arguments: tool_arguments(&block["input"])?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            (
                text,
                calls,
                payload["usage"]["input_tokens"].as_u64().unwrap_or(0),
                payload["usage"]["output_tokens"].as_u64().unwrap_or(0),
            )
        }
        Provider::Gemini => {
            let parts = payload["candidates"][0]["content"]["parts"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let text = parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let calls = parts
                .iter()
                .filter_map(|part| part.get("functionCall"))
                .map(|call| {
                    let name = call["name"].as_str().unwrap_or_default().to_owned();
                    Ok(ToolCall {
                        id: name.clone(),
                        name,
                        arguments: tool_arguments(&call["args"])?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            (
                text,
                calls,
                payload["usageMetadata"]["promptTokenCount"]
                    .as_u64()
                    .unwrap_or(0),
                payload["usageMetadata"]["candidatesTokenCount"]
                    .as_u64()
                    .unwrap_or(0),
            )
        }
        Provider::WorkersAi => {
            let calls = payload["result"]["tool_calls"]
                .as_array()
                .or_else(|| payload["tool_calls"].as_array())
                .into_iter()
                .flatten()
                .map(|call| {
                    let function = &call["function"];
                    let name = call["name"]
                        .as_str()
                        .or_else(|| function["name"].as_str())
                        .unwrap_or_default();
                    let arguments = if call["arguments"].is_null() {
                        &function["arguments"]
                    } else {
                        &call["arguments"]
                    };
                    Ok(ToolCall {
                        id: call["id"].as_str().unwrap_or_default().to_owned(),
                        name: name.to_owned(),
                        arguments: tool_arguments(arguments)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            (
                payload["result"]["response"]
                    .as_str()
                    .or_else(|| payload["response"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                calls,
                payload["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                payload["usage"]["completion_tokens"].as_u64().unwrap_or(0),
            )
        }
        Provider::Local => (String::new(), Vec::new(), 0, 0),
    };
    if text.trim().is_empty() && calls.is_empty() {
        return Err(ForgeError::BadRequest(
            "provider response contained no text or tool calls".to_owned(),
        ));
    }
    Ok(Completion {
        text,
        tool_calls: calls,
        input_tokens,
        output_tokens,
    })
}

/// Returns provider-neutral JSON function definitions for mailbox tools.
#[must_use]
pub fn tool_definitions() -> Vec<serde_json::Value> {
    [
        ("search_messages", "Search messages in authorized mailboxes.", serde_json::json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]})),
        ("read_message", "Read one message by its ID.", serde_json::json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"]})),
        ("list_threads", "List recent message threads.", serde_json::json!({"type":"object","properties":{"limit":{"type":"integer"}}})),
        ("list_messages", "List messages in a folder, newest first. Use unread_only to find unread mail.", serde_json::json!({"type":"object","properties":{"folder":{"type":"string","default":"inbox"},"unread_only":{"type":"boolean","default":false},"limit":{"type":"integer","minimum":1,"maximum":50,"default":20}}})),
        ("draft_reply", "Create a draft reply for review.", serde_json::json!({"type":"object","properties":{"message_id":{"type":"string"},"to":{"type":"array","items":{"type":"string"}},"subject":{"type":"string"},"body_text":{"type":"string"},"mailbox_id":{"type":"string"}},"required":["body_text"]})),
        ("send_message", "Request to send a message; approval may be required.", serde_json::json!({"type":"object","properties":{"mailbox_id":{"type":"string"},"to":{"type":"array","items":{"type":"string"}},"subject":{"type":"string"},"body_text":{"type":"string"}},"required":["to","subject","body_text"]})),
        ("list_events", "List upcoming calendar events.", serde_json::json!({"type":"object","properties":{"from":{"type":"integer"},"to":{"type":"integer"}}})),
        ("create_event", "Create a calendar event.", serde_json::json!({"type":"object","properties":{"title":{"type":"string"},"starts_at":{"type":"integer"},"ends_at":{"type":"integer"},"description":{"type":"string"}},"required":["title","starts_at","ends_at"]})),
        ("search_contacts", "Search contacts in the current workspace.", serde_json::json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]})),
    ]
    .into_iter()
    .map(|(name, description, parameters)| {
        serde_json::json!({
            "type":"function",
            "function":{"name":name,"description":description,"parameters":parameters}
        })
    })
    .collect()
}

/// Executes a read, draft, calendar, or contact tool using the caller's mailbox scope.
#[expect(
    clippy::too_many_arguments,
    reason = "tools need distinct read/send scopes and caller execution context"
)]
pub async fn execute_tool(
    name: &str,
    arguments: &serde_json::Value,
    db: &dyn Database,
    store: &dyn ObjectStore,
    scope: &MailboxScope,
    send_scope: &MailboxScope,
    user_id: &str,
    now_unix: i64,
) -> Result<serde_json::Value> {
    match name {
        "search_messages" => {
            let query = arguments["query"].as_str().unwrap_or_default();
            let page =
                search_messages_scoped(db, scope, None, query, PageRequest::default()).await?;
            Ok(
                serde_json::json!({"items":page.items.iter().map(|message| serde_json::json!({
                "id":message.id,"subject":message.subject,"sender":message.sender_address,
                "snippet":message.snippet,"thread_id":message.thread_id,
            })).collect::<Vec<_>>() }),
            )
        }
        "read_message" => {
            let id = arguments["id"].as_str().unwrap_or_default();
            let Some(detail) = get_message_detail_with_options(db, scope, id, false).await? else {
                return Err(ForgeError::NotFound(
                    "message not found in authorized mailboxes".to_owned(),
                ));
            };
            Ok(serde_json::json!({
                "id":detail.summary.id,"subject":detail.summary.subject,
                "sender":detail.summary.sender_address,"body":detail.body_text,
            }))
        }
        "list_threads" => {
            let mailbox_ids = scope.mailbox_ids();
            if mailbox_ids.is_empty() {
                return Ok(serde_json::json!({"items":[]}));
            }
            let placeholders = std::iter::repeat_n("?", mailbox_ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT thread_id, MAX(subject) AS subject, MAX(received_at) AS updated_at, COUNT(*) AS message_count
                 FROM messages WHERE mailbox_id IN ({placeholders}) GROUP BY thread_id
                 ORDER BY updated_at DESC LIMIT ?"
            );
            let mut params = mailbox_ids
                .iter()
                .map(|id| SqlValue::from(id.as_str()))
                .collect::<Vec<_>>();
            params.push(SqlValue::from(
                arguments["limit"].as_i64().unwrap_or(20).clamp(1, 50),
            ));
            let rows = db.query(&sql, &params).await?;
            Ok(
                serde_json::json!({"items":rows.into_iter().map(|row| serde_json::json!({
                "thread_id":row.text("thread_id").unwrap_or_default(),
                "subject":row.text("subject").unwrap_or_default(),
                "updated_at":row.i64("updated_at").unwrap_or(0),
                "message_count":row.i64("message_count").unwrap_or(0),
            })).collect::<Vec<_>>() }),
            )
        }
        "list_messages" => {
            let mailbox_ids = scope.mailbox_ids();
            if mailbox_ids.is_empty() {
                return Ok(serde_json::json!({"items":[],"unread_count":0}));
            }
            let folder = arguments["folder"]
                .as_str()
                .filter(|folder| !folder.is_empty())
                .unwrap_or("inbox");
            let unread_only = arguments["unread_only"].as_bool().unwrap_or(false);
            let limit = arguments["limit"].as_i64().unwrap_or(20).clamp(1, 50);
            let placeholders = std::iter::repeat_n("?", mailbox_ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let folder_filter =
                format!("m.mailbox_id IN ({placeholders}) AND (f.system_role = ? OR f.slug = ?)");
            let mut count_params = mailbox_ids
                .iter()
                .map(|id| SqlValue::from(id.as_str()))
                .collect::<Vec<_>>();
            count_params.push(SqlValue::from(folder));
            count_params.push(SqlValue::from(folder));
            let unread_count = db
                .query_one(
                    &format!(
                        "SELECT COUNT(*) AS unread_count FROM messages m
                         JOIN folders f ON f.id = m.folder_id
                         WHERE {folder_filter} AND NOT m.is_read"
                    ),
                    &count_params,
                )
                .await?
                .map(|row| row.i64("unread_count").unwrap_or_default())
                .unwrap_or_default();

            let mut params = mailbox_ids
                .iter()
                .map(|id| SqlValue::from(id.as_str()))
                .collect::<Vec<_>>();
            params.push(SqlValue::from(folder));
            params.push(SqlValue::from(folder));
            params.push(SqlValue::from(limit));
            let unread_filter = if unread_only {
                " AND NOT m.is_read"
            } else {
                ""
            };
            let rows = db
                .query(
                    &format!(
                        "SELECT m.id, m.subject, m.sender_address, m.sender_name,
                                m.received_at, m.is_read, m.is_starred
                         FROM messages m
                         JOIN folders f ON f.id = m.folder_id
                         WHERE {folder_filter}{unread_filter}
                         ORDER BY m.received_at DESC LIMIT ?"
                    ),
                    &params,
                )
                .await?;
            Ok(serde_json::json!({
                "items":rows.into_iter().map(|row| serde_json::json!({
                    "id":row.text("id").unwrap_or_default(),
                    "subject":row.text("subject").unwrap_or_default(),
                    "sender":row.text("sender_address").unwrap_or_default(),
                    "sender_name":row.text("sender_name").unwrap_or_default(),
                    "received_at":row.i64("received_at").unwrap_or_default(),
                    "is_read":row.bool("is_read").unwrap_or_default(),
                    "is_starred":row.bool("is_starred").unwrap_or_default(),
                })).collect::<Vec<_>>(),
                "unread_count":unread_count,
            }))
        }
        "draft_reply" => {
            let context_mailbox_id = if let Some(message_id) = arguments["message_id"].as_str() {
                let Some(detail) =
                    get_message_detail_with_options(db, scope, message_id, false).await?
                else {
                    return Err(ForgeError::NotFound(
                        "message not found in authorized mailboxes".to_owned(),
                    ));
                };
                Some(detail.summary.mailbox_id)
            } else {
                None
            };
            let mailbox_id = if let Some(id) = arguments["mailbox_id"].as_str() {
                if !send_scope.contains(id) {
                    return Err(ForgeError::Forbidden(
                        "send permission denied for mailbox".to_owned(),
                    ));
                }
                id
            } else if let Some(id) = context_mailbox_id.as_deref() {
                if !send_scope.contains(id) {
                    return Err(ForgeError::Forbidden(
                        "send permission denied for message mailbox".to_owned(),
                    ));
                }
                id
            } else {
                send_scope
                    .mailbox_ids()
                    .first()
                    .map(String::as_str)
                    .ok_or_else(|| {
                        ForgeError::Forbidden("no authorized mailbox is available".to_owned())
                    })?
            };
            let recipients = arguments["to"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let input = DraftInput {
                mailbox_id: mailbox_id.to_owned(),
                to: recipients,
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: arguments["subject"].as_str().unwrap_or_default().to_owned(),
                body_text: arguments["body_text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                body_html: None,
                in_reply_to: arguments["message_id"].as_str().map(str::to_owned),
                references: None,
                attachments: Vec::new(),
            };
            let draft = save_draft(db, store, send_scope, &input, now_unix).await?;
            serde_json::to_value(draft).map_err(|error| ForgeError::Internal(error.to_string()))
        }
        "list_events" => {
            if scope.mailbox_ids().is_empty() {
                return Err(ForgeError::Forbidden("mailbox access required".to_owned()));
            }
            let from = arguments["from"].as_i64().unwrap_or(now_unix);
            let to = arguments["to"].as_i64().unwrap_or(now_unix + 30 * 86_400);
            let rows = db.query(
                "SELECT id, title, starts_at, ends_at, location FROM calendar_events WHERE user_id = ? AND starts_at >= ? AND starts_at <= ? ORDER BY starts_at LIMIT 100",
                &[SqlValue::from(user_id), SqlValue::from(from), SqlValue::from(to)],
            ).await?;
            Ok(
                serde_json::json!({"items":rows.into_iter().map(|row| serde_json::json!({
                "id":row.text("id").unwrap_or_default(),"title":row.text("title").unwrap_or_default(),
                "starts_at":row.i64("starts_at").unwrap_or(0),"ends_at":row.i64("ends_at").unwrap_or(0),
                "location":row.opt_text("location").ok().flatten(),
            })).collect::<Vec<_>>() }),
            )
        }
        "create_event" => {
            if scope.mailbox_ids().is_empty() {
                return Err(ForgeError::Forbidden("mailbox access required".to_owned()));
            }
            let input = CalendarEventInput {
                title: arguments["title"].as_str().unwrap_or_default().to_owned(),
                description: arguments["description"].as_str().map(str::to_owned),
                location: None,
                starts_at: arguments["starts_at"].as_i64().unwrap_or_default(),
                ends_at: arguments["ends_at"].as_i64().unwrap_or_default(),
                all_day: false,
                reminder_minutes: Some(0),
            };
            let event = create_calendar_event(db, user_id, &input, now_unix).await?;
            serde_json::to_value(event).map_err(|error| ForgeError::Internal(error.to_string()))
        }
        "search_contacts" => {
            if scope.mailbox_ids().is_empty() {
                return Err(ForgeError::Forbidden("mailbox access required".to_owned()));
            }
            let query = arguments["query"].as_str().unwrap_or_default();
            let rows = db.query(
                "SELECT id, full_name, email, organization FROM contacts WHERE user_id = ? AND (lower(full_name) LIKE lower(?) OR lower(email) LIKE lower(?)) ORDER BY full_name LIMIT 20",
                &[SqlValue::from(user_id), SqlValue::from(format!("%{query}%")), SqlValue::from(format!("%{query}%"))],
            ).await?;
            Ok(
                serde_json::json!({"items":rows.into_iter().map(|row| serde_json::json!({
                "id":row.text("id").unwrap_or_default(),"name":row.text("full_name").unwrap_or_default(),
                "email":row.opt_text("email").ok().flatten(),"organization":row.opt_text("organization").ok().flatten(),
            })).collect::<Vec<_>>() }),
            )
        }
        _ => Err(ForgeError::BadRequest("unsupported agent tool".to_owned())),
    }
}

/// Calculates model cost in micro-dollars from the `ai_model_prices` settings object.
#[must_use]
pub fn calculate_cost_micros(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    price_table: &serde_json::Value,
) -> u64 {
    let price = &price_table[model];
    let input_rate = price["input_per_million_micros"].as_u64().unwrap_or(0);
    let output_rate = price["output_per_million_micros"].as_u64().unwrap_or(0);
    input_tokens
        .saturating_mul(input_rate)
        .saturating_add(output_tokens.saturating_mul(output_rate))
        / 1_000_000
}

struct QueuedJobRuntime<'a> {
    http: &'a dyn HttpClient,
    #[cfg(feature = "workers")]
    workers_ai: Option<&'a worker::Ai>,
}

/// Processes a queued unread-summary job with the configured HTTP provider.
pub async fn process_queued_job(
    db: &dyn Database,
    job_id: &str,
    now_unix: i64,
    events: Option<&dyn EventPublisher>,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
) -> Result<bool> {
    process_queued_job_inner(
        db,
        job_id,
        now_unix,
        events,
        secret_key,
        QueuedJobRuntime {
            http,
            #[cfg(feature = "workers")]
            workers_ai: None,
        },
    )
    .await
}

/// Processes a queued unread-summary job, preferring the Workers AI binding when configured.
#[cfg(feature = "workers")]
pub async fn process_queued_job_with_binding(
    db: &dyn Database,
    job_id: &str,
    now_unix: i64,
    events: Option<&dyn EventPublisher>,
    http: &dyn HttpClient,
    secret_key: &[u8; 32],
    workers_ai: Option<&worker::Ai>,
) -> Result<bool> {
    process_queued_job_inner(
        db,
        job_id,
        now_unix,
        events,
        secret_key,
        QueuedJobRuntime { http, workers_ai },
    )
    .await
}

async fn process_queued_job_inner(
    db: &dyn Database,
    job_id: &str,
    now_unix: i64,
    events: Option<&dyn EventPublisher>,
    secret_key: &[u8; 32],
    runtime: QueuedJobRuntime<'_>,
) -> Result<bool> {
    let Some(job) = db
        .query_one(
            "SELECT user_id, conversation_id, input_text, status FROM agent_jobs WHERE id = ?",
            &[SqlValue::from(job_id)],
        )
        .await?
    else {
        return Ok(false);
    };
    if matches!(job.text("status")?.as_str(), "completed" | "failed") {
        return Ok(true);
    }
    let user_id = job.text("user_id")?;
    let conversation_id = job.text("conversation_id")?;
    let Some(conversation) = db
        .query_one(
            "SELECT mailbox_id FROM agent_conversations WHERE id = ? AND user_id = ?",
            &[
                SqlValue::from(conversation_id.as_str()),
                SqlValue::from(user_id.as_str()),
            ],
        )
        .await?
    else {
        return Err(ForgeError::NotFound(
            "agent conversation not found".to_owned(),
        ));
    };
    let mailbox_id = conversation.text("mailbox_id")?;
    let scope = resolve_mailbox_scope(db, &user_id, MailboxPermission::ReadOnly).await?;
    if !scope.contains(&mailbox_id) {
        return Err(ForgeError::Forbidden("mailbox access denied".to_owned()));
    }
    db.execute(
        "UPDATE agent_jobs SET status = 'running', progress = 'Gathering unread messages', updated_at = ? WHERE id = ?",
        &[SqlValue::from(now_unix), SqlValue::from(job_id)],
    )
    .await?;
    if let Some(events) = events {
        events
            .publish(RealtimeEvent {
                topic: format!("mailbox:{mailbox_id}"),
                event_type: "agent.progress".to_owned(),
                payload: serde_json::json!({"job_id":job_id,"status":"running","progress":"Gathering unread messages"}),
                timestamp: now_unix,
            })
            .await?;
    }
    let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT subject, sender_address, snippet, received_at FROM messages
         WHERE is_read = 0 AND mailbox_id IN ({placeholders})
         ORDER BY received_at DESC LIMIT 50"
    );
    let params = scope
        .mailbox_ids()
        .iter()
        .map(|id| SqlValue::from(id.as_str()))
        .collect::<Vec<_>>();
    let rows = db.query(&sql, &params).await?;
    let local_summary = if rows.is_empty() {
        "There are no unread messages in the authorized mailboxes.".to_owned()
    } else {
        let lines = rows
            .iter()
            .map(|row| {
                format!(
                    "- {} — {}: {}",
                    row.text("subject").unwrap_or_default(),
                    row.text("sender_address").unwrap_or_default(),
                    row.text("snippet").unwrap_or_default()
                )
            })
            .collect::<Vec<_>>();
        format!("Unread messages ({}):\n{}", rows.len(), lines.join("\n"))
    };
    let config = crate::routes::load_agent_provider_config(db, secret_key).await?;
    let (result, input_tokens, output_tokens) = if config.provider == Provider::Local {
        let input_tokens = u64::try_from(
            job.text("input_text")?
                .len()
                .saturating_add(local_summary.len())
                .div_ceil(4),
        )
        .unwrap_or(0);
        let output_tokens = u64::try_from(local_summary.len().div_ceil(4)).unwrap_or(0);
        (local_summary.clone(), input_tokens, output_tokens)
    } else {
        let prompt = format!(
            "{}\n\nUnread messages available to summarize:\n{}",
            job.text("input_text")?,
            local_summary
        );
        let display_name = crate::repo::find_user_by_id(db, &user_id)
            .await?
            .map_or_else(|| "the user".to_owned(), |user| user.display_name);
        let current_utc = chrono::DateTime::<chrono::Utc>::from_timestamp(now_unix, 0).map_or_else(
            || "unknown".to_owned(),
            |datetime| datetime.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
        let system_prompt = format!(
            "Summarize the supplied unread messages accurately and concisely for {display_name} in mailbox {mailbox_id}. Current UTC date/time: {current_utc}. When the user says \"this email\" or \"this message\", use the current message context below. Use list_messages for unread or folder questions. This queued summary already includes the authorized unread messages below. Do not invent details or claim to have performed actions."
        );
        let messages = [
            ChatMessage {
                role: "system".to_owned(),
                content: system_prompt,
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: prompt,
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
        ];
        let completion = {
            #[cfg(feature = "workers")]
            if config.provider == Provider::WorkersAi
                && let Some(ai) = runtime.workers_ai.as_ref()
            {
                complete_with_binding(ai, &config, &messages, &[])
                    .await
                    .map_err(|error| ProviderFailure {
                        status: None,
                        message: format!("Workers AI error: {}", provider_error_message(&error)),
                    })
            } else {
                complete_detailed(runtime.http, &config, &messages, &[]).await
            }
            #[cfg(not(feature = "workers"))]
            {
                complete_detailed(runtime.http, &config, &messages, &[]).await
            }
        };
        let completion = match completion {
            Ok(completion) => completion,
            Err(failure) => {
                let error = format!("AI provider error: {}", failure.message)
                    .chars()
                    .take(300)
                    .collect::<String>();
                let error_id = wasi_forge::auth::password::generate_opaque_token("agm")?;
                db.execute(
                    "UPDATE agent_jobs SET status = 'failed', progress = ?, result = ?, updated_at = ? WHERE id = ?",
                    &[
                        SqlValue::from(error.as_str()),
                        SqlValue::from(error.as_str()),
                        SqlValue::from(now_unix),
                        SqlValue::from(job_id),
                    ],
                )
                .await?;
                db.execute(
                    "INSERT INTO agent_chat_messages (id, conversation_id, role, content, tool_trace_json, created_at) VALUES (?, ?, 'assistant', ?, '[]', ?)",
                    &[
                        SqlValue::from(error_id.as_str()),
                        SqlValue::from(conversation_id.as_str()),
                        SqlValue::from(error.as_str()),
                        SqlValue::from(now_unix),
                    ],
                )
                .await?;
                if let Some(events) = events {
                    events
                        .publish(RealtimeEvent {
                            topic: format!("mailbox:{mailbox_id}"),
                            event_type: "agent.failed".to_owned(),
                            payload: serde_json::json!({
                                "job_id":job_id,
                                "conversation_id":conversation_id,
                                "error":error,
                            }),
                            timestamp: now_unix,
                        })
                        .await?;
                }
                return Ok(false);
            }
        };
        (
            completion.text,
            completion.input_tokens,
            completion.output_tokens,
        )
    };
    let price_sql = match db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => {
            "SELECT `value` AS setting_value FROM app_settings WHERE `key` = 'ai_model_prices'"
        }
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "SELECT value AS setting_value FROM app_settings WHERE key = 'ai_model_prices'"
        }
    };
    let prices = db
        .query_one(price_sql, &[])
        .await?
        .and_then(|row| row.text("setting_value").ok())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .unwrap_or_default();
    let model = config.model.as_str();
    let cost = calculate_cost_micros(model, input_tokens, output_tokens, &prices);
    let usage_id = wasi_forge::auth::password::generate_opaque_token("aiu")?;
    db.execute(
        "INSERT INTO ai_usage (id, user_id, model, request_type, input_tokens, output_tokens, cost_micros, created_at) VALUES (?, ?, ?, 'agent-job', ?, ?, ?, ?)",
        &[
            SqlValue::from(usage_id.as_str()),
            SqlValue::from(user_id.as_str()),
            SqlValue::from(model),
            SqlValue::from(i64::try_from(input_tokens).unwrap_or(i64::MAX)),
            SqlValue::from(i64::try_from(output_tokens).unwrap_or(i64::MAX)),
            SqlValue::from(i64::try_from(cost).unwrap_or(i64::MAX)),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    let message_id = wasi_forge::auth::password::generate_opaque_token("agm")?;
    db.execute(
        "INSERT INTO agent_chat_messages (id, conversation_id, role, content, tool_trace_json, created_at) VALUES (?, ?, 'assistant', ?, '[]', ?)",
        &[
            SqlValue::from(message_id.as_str()),
            SqlValue::from(conversation_id.as_str()),
            SqlValue::from(result.as_str()),
            SqlValue::from(now_unix),
        ],
    )
    .await?;
    db.execute(
        "UPDATE agent_jobs SET status = 'completed', progress = 'Complete', result = ?, updated_at = ? WHERE id = ?",
        &[SqlValue::from(result.as_str()), SqlValue::from(now_unix), SqlValue::from(job_id)],
    )
    .await?;
    db.execute(
        "UPDATE agent_conversations SET updated_at = ? WHERE id = ?",
        &[
            SqlValue::from(now_unix),
            SqlValue::from(conversation_id.as_str()),
        ],
    )
    .await?;
    if let Some(events) = events {
        events
            .publish(RealtimeEvent {
                topic: format!("mailbox:{mailbox_id}"),
                event_type: "agent.completed".to_owned(),
                payload: serde_json::json!({"job_id":job_id,"conversation_id":conversation_id}),
                timestamp: now_unix,
            })
            .await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{
        ChatAttachment, ChatMessage, Provider, ProviderConfig, calculate_cost_micros, complete,
        complete_detailed, openai_messages,
    };
    use bytes::Bytes;
    use wasi_forge::http_client::{HttpResponse, MemoryHttpClient};

    fn config(provider: Provider) -> ProviderConfig {
        ProviderConfig {
            provider,
            model: "test-model".to_owned(),
            api_key: "test-key".to_owned(),
            account_id: "account".to_owned(),
            base_url: "https://llm.example.test/v1".to_owned(),
            ..ProviderConfig::default()
        }
    }

    #[tokio::test]
    async fn local_provider_is_deterministic_and_does_not_make_http_requests() {
        let client = MemoryHttpClient::new();
        let result = complete(
            &client,
            &ProviderConfig::default(),
            &[ChatMessage {
                role: "user".to_owned(),
                content: "summarize my unread".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            }],
            &[],
        )
        .await;
        assert!(result.is_ok());
        assert!(
            client
                .recorded_requests()
                .is_ok_and(|requests| requests.is_empty())
        );
    }

    #[test]
    fn workers_ai_omits_binary_data_and_inlines_text_attachments() {
        let messages = [ChatMessage {
            role: "user".to_owned(),
            content: "Review these files".to_owned(),
            tool_calls: None,
            tool_call_id: None,
            attachments: vec![
                ChatAttachment::Image {
                    media_type: "image/png".to_owned(),
                    data_base64: "image-secret-data".to_owned(),
                },
                ChatAttachment::Pdf {
                    filename: "report.pdf".to_owned(),
                    data_base64: "pdf-secret-data".to_owned(),
                },
                ChatAttachment::Text {
                    label: "notes.txt".to_owned(),
                    text: "Use the revised schedule.".to_owned(),
                },
            ],
        }];
        let payload = openai_messages(&messages, &Provider::WorkersAi);
        let serialized = payload[0]["content"].to_string();
        assert!(!serialized.contains("image-secret-data"));
        assert!(!serialized.contains("pdf-secret-data"));
        assert!(serialized.contains("Image attachment not supported by this provider"));
        assert!(serialized.contains("report.pdf"));
        assert!(serialized.contains("Use the revised schedule."));
        assert!(serialized.contains("Review these files"));
    }

    #[tokio::test]
    async fn openai_provider_sends_chat_completions_shape_and_parses_tools() {
        let client = MemoryHttpClient::new();
        assert!(client.push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(br#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c1","function":{"name":"search_messages","arguments":"{\"query\":\"invoice\"}"}}]}}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#),
        }).is_ok());
        let result = complete(
            &client,
            &config(Provider::OpenAi),
            &[ChatMessage {
                role: "user".to_owned(),
                content: "find invoice".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            }],
            &[],
        )
        .await;
        assert!(
            result
                .as_ref()
                .is_ok_and(|completion| completion.tool_calls[0].name == "search_messages")
        );
        let requests = client.recorded_requests().unwrap_or_default();
        assert_eq!(
            requests[0].url,
            "https://api.openai.com/v1/chat/completions"
        );
        assert!(String::from_utf8_lossy(&requests[0].body).contains("\"model\":\"test-model\""));
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| { name == "authorization" && value == "Bearer test-key" })
        );
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap_or_default();
        assert_eq!(body["messages"][0]["content"], "find invoice");
    }

    #[tokio::test]
    async fn anthropic_provider_sends_messages_shape_and_parses_tool_use() {
        let client = MemoryHttpClient::new();
        assert!(client.push_response(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: Bytes::from_static(br#"{"content":[{"type":"tool_use","id":"t1","name":"read_message","input":{"id":"msg-1"}}],"usage":{"input_tokens":20,"output_tokens":4}}"#),
        }).is_ok());
        let result = complete(
            &client,
            &config(Provider::Anthropic),
            &[ChatMessage {
                role: "user".to_owned(),
                content: "read message".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            }],
            &[],
        )
        .await;
        assert!(
            result
                .as_ref()
                .is_ok_and(|completion| completion.tool_calls[0].arguments["id"] == "msg-1")
        );
        let requests = client.recorded_requests().unwrap_or_default();
        assert_eq!(requests[0].url, "https://api.anthropic.com/v1/messages");
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| name == "x-api-key" && value == "test-key")
        );
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap_or_default();
        assert_eq!(body["messages"][0]["content"], "read message");
    }

    #[tokio::test]
    async fn workers_ai_and_openai_compatible_build_distinct_endpoints() {
        for (provider, endpoint) in [
            (
                Provider::WorkersAi,
                "https://api.cloudflare.com/client/v4/accounts/account/ai/run/test-model",
            ),
            (
                Provider::OpenAiCompatible,
                "https://llm.example.test/v1/chat/completions",
            ),
        ] {
            let client = MemoryHttpClient::new();
            assert!(client.push_response(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Bytes::from_static(br#"{"result":{"response":"ok"},"choices":[{"message":{"content":"ok"}}]}"#),
            }).is_ok());
            let _ = complete(&client, &config(provider), &[], &[]).await;
            let requests = client.recorded_requests().unwrap_or_default();
            assert_eq!(requests[0].url, endpoint);
            assert!(
                requests[0]
                    .headers
                    .iter()
                    .any(|(name, value)| { name == "authorization" && value == "Bearer test-key" })
            );
            let body: serde_json::Value =
                serde_json::from_slice(&requests[0].body).unwrap_or_default();
            if endpoint.contains("cloudflare") {
                assert_eq!(body["messages"], serde_json::json!([]));
                assert_eq!(body["max_tokens"], 1024);
            } else {
                assert_eq!(body["model"], "test-model");
                assert!(body["messages"].is_array());
            }
        }
    }

    #[test]
    fn model_cost_uses_price_table_per_million_tokens() {
        let prices = serde_json::json!({
            "model-a": {
                "input_per_million_micros": 150_000,
                "output_per_million_micros": 600_000
            }
        });
        assert_eq!(
            calculate_cost_micros("model-a", 1_000_000, 2_000_000, &prices),
            1_350_000
        );
        assert_eq!(calculate_cost_micros("unknown", 100, 100, &prices), 0);
    }

    #[test]
    fn workers_ai_tool_call_response_is_normalized() {
        let payload = serde_json::json!({
            "result": {
                "response": "",
                "tool_calls": [{
                    "id": "call-1",
                    "name": "search_messages",
                    "arguments": {"query":"launch"}
                }]
            },
            "usage": {"prompt_tokens": 9, "completion_tokens": 2}
        });
        let completion = super::parse_response(&Provider::WorkersAi, &payload);
        assert!(completion.is_ok_and(|completion| {
            completion.tool_calls.first().is_some_and(|call| {
                call.name == "search_messages" && call.arguments["query"] == "launch"
            })
        }));
    }

    #[tokio::test]
    async fn openai_tool_results_use_provider_tool_message_shape() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Bytes::from_static(br#"{"choices":[{"message":{"content":"done"}}]}"#),
                })
                .is_ok()
        );
        let messages = [
            ChatMessage {
                role: "user".to_owned(),
                content: "search for an invoice".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: String::new(),
                tool_calls: Some(vec![super::ToolCall {
                    id: "call-1".to_owned(),
                    name: "search_messages".to_owned(),
                    arguments: serde_json::json!({"query":"invoice"}),
                }]),
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "tool".to_owned(),
                content: "{\"items\":[]}".to_owned(),
                tool_calls: None,
                tool_call_id: Some("call-1".to_owned()),
                attachments: Vec::new(),
            },
        ];
        let result = complete(&client, &config(Provider::OpenAi), &messages, &[]).await;
        assert!(result.is_ok());
        let requests = client.recorded_requests().unwrap_or_default();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap_or_default();
        assert_eq!(
            body["messages"][1]["tool_calls"][0]["function"]["name"],
            "search_messages"
        );
        assert_eq!(body["messages"][2]["role"], "tool");
        assert_eq!(body["messages"][2]["tool_call_id"], "call-1");
    }

    #[tokio::test]
    async fn anthropic_tool_results_use_tool_use_and_tool_result_blocks() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Bytes::from_static(br#"{"content":[{"type":"text","text":"done"}]}"#),
                })
                .is_ok()
        );
        let messages = [
            ChatMessage {
                role: "user".to_owned(),
                content: "search for an invoice".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: String::new(),
                tool_calls: Some(vec![super::ToolCall {
                    id: "tool-1".to_owned(),
                    name: "search_messages".to_owned(),
                    arguments: serde_json::json!({"query":"invoice"}),
                }]),
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "tool".to_owned(),
                content: "{\"items\":[]}".to_owned(),
                tool_calls: None,
                tool_call_id: Some("tool-1".to_owned()),
                attachments: Vec::new(),
            },
        ];
        let result = complete(&client, &config(Provider::Anthropic), &messages, &[]).await;
        assert!(result.is_ok());
        let requests = client.recorded_requests().unwrap_or_default();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap_or_default();
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "tool-1");
    }

    #[test]
    fn malformed_provider_tool_arguments_are_rejected() {
        let payload = serde_json::json!({
            "choices":[{"message":{"tool_calls":[{
                "id":"call-1",
                "function":{"name":"search_messages","arguments":"not-json"}
            }]}}]
        });
        assert!(super::parse_response(&Provider::OpenAi, &payload).is_err());
    }

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "Gemini request test uses expect for fixture diagnostics"
    )]
    async fn gemini_builds_generate_content_request_and_parses_usage() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Bytes::from_static(
                        br#"{"candidates":[{"content":{"parts":[{"text":"Gemini reply"}]}}],"usageMetadata":{"promptTokenCount":13,"candidatesTokenCount":4}}"#,
                    ),
                })
                .is_ok()
        );
        let mut provider_config = config(Provider::Gemini);
        provider_config.model.clear();
        provider_config.base_url = "http://localhost:9000".to_owned();
        let messages = [
            ChatMessage {
                role: "system".to_owned(),
                content: "Be concise.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: "Hello".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
        ];
        let completion = complete(&client, &provider_config, &messages, &[])
            .await
            .expect("Gemini completion");
        assert_eq!(completion.text, "Gemini reply");
        assert_eq!(completion.input_tokens, 13);
        assert_eq!(completion.output_tokens, 4);
        let requests = client.recorded_requests().expect("recorded Gemini request");
        assert_eq!(
            requests[0].url,
            "http://localhost:9000/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| name == "x-goog-api-key" && value == "test-key")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&requests[0].body).expect("Gemini request JSON");
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be concise.");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Hello");
        assert_eq!(
            body["generationConfig"]["temperature"].as_f64(),
            Some(f64::from(provider_config.temperature))
        );
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 1024);
    }

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "Anthropic-compatible request test uses expect for fixture diagnostics"
    )]
    async fn anthropic_compatible_normalizes_v1_and_merges_consecutive_roles() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Bytes::from_static(
                        br#"{"content":[{"type":"text","text":"Compatible reply"}],"usage":{"input_tokens":9,"output_tokens":3}}"#,
                    ),
                })
                .is_ok()
        );
        let mut provider_config = config(Provider::AnthropicCompatible);
        provider_config.base_url = "https://anthropic.example.test/v1/".to_owned();
        let messages = [
            ChatMessage {
                role: "system".to_owned(),
                content: "System instruction.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: "First user turn.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: "Second user turn.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: "First assistant turn.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: "Second assistant turn.".to_owned(),
                tool_calls: None,
                tool_call_id: None,
                attachments: Vec::new(),
            },
        ];
        let completion = complete(&client, &provider_config, &messages, &[])
            .await
            .expect("Anthropic-compatible completion");
        assert_eq!(completion.text, "Compatible reply");
        assert_eq!(completion.input_tokens, 9);
        assert_eq!(completion.output_tokens, 3);
        let requests = client
            .recorded_requests()
            .expect("recorded Anthropic-compatible request");
        assert_eq!(
            requests[0].url,
            "https://anthropic.example.test/v1/messages"
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| { name == "x-api-key" && value == "test-key" })
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| { name == "anthropic-version" && value == "2023-06-01" })
        );
        let body: serde_json::Value =
            serde_json::from_slice(&requests[0].body).expect("Anthropic-compatible JSON");
        assert_eq!(body["system"], "System instruction.");
        assert_eq!(body["messages"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(
            body["messages"][0]["content"],
            "First user turn.\n\nSecond user turn."
        );
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert_eq!(
            body["messages"][1]["content"],
            "First assistant turn.\n\nSecond assistant turn."
        );
    }

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "provider error test uses expect for fixture diagnostics"
    )]
    async fn provider_errors_surface_response_details_without_echoing_the_key() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 401,
                    headers: Vec::new(),
                    body: Bytes::from_static(
                        br#"{"type":"error","error":{"message":"invalid x-api-key test-key"}}"#,
                    ),
                })
                .is_ok()
        );
        let error = complete_detailed(&client, &config(Provider::Anthropic), &[], &[])
            .await
            .expect_err("401 should be a provider failure");
        assert_eq!(error.status, Some(401));
        assert_eq!(
            error.message,
            "Anthropic error 401: invalid x-api-key [redacted]"
        );
        assert!(!error.message.contains("test-key"));
    }

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "empty provider response test uses expect for fixture diagnostics"
    )]
    async fn empty_real_provider_response_is_an_error() {
        let client = MemoryHttpClient::new();
        assert!(
            client
                .push_response(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Bytes::from_static(b"{}"),
                })
                .is_ok()
        );
        let error = complete_detailed(&client, &config(Provider::OpenAi), &[], &[])
            .await
            .expect_err("empty response must not fall back");
        assert!(
            error
                .message
                .contains("provider response contained no text or tool calls")
        );
    }
}
